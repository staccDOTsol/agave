//! Fork-local instruction ordinals. The slow map is persistent: taking a child
//! bank or snapshot shares its tree, and updates copy only their search paths.
use {
    super::Bank,
    imbl::OrdMap,
    solana_clock::Slot,
    solana_hash::Hash,
    solana_lattice_hash::lt_hash::{LtHash, SingleLtHashUpdater, with_thread_hasher},
    solana_pubkey::Pubkey,
    solana_sha256_hasher::hashv,
    std::io::{self, BufRead, Read, Write},
};

use holosol_registry_interface::WINDOW_SLOTS;
const MAGIC: &[u8; 8] = b"HOLCNT01";
const REWARD_MAGIC: &[u8; 8] = b"HOLREW01";

/// Balance before the first fee deposit to a delegated stake account in the
/// current partitioned reward interval. Unpaid rewards use these values on restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RewardBalance {
    pub(super) lamports: u64,
    pub(super) principal: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceCounts {
    fast: OrdMap<Pubkey, u64>,
    slow: OrdMap<(Pubkey, Pubkey), u64>,
    fast_hash: LtHash,
    slow_hash: LtHash,
    reward_balances: OrdMap<Pubkey, RewardBalance>,
    reward_hash: LtHash,
}

impl Default for ReferenceCounts {
    fn default() -> Self {
        Self {
            fast: OrdMap::new(),
            slow: OrdMap::new(),
            fast_hash: LtHash::identity(),
            slow_hash: LtHash::identity(),
            reward_balances: OrdMap::new(),
            reward_hash: LtHash::identity(),
        }
    }
}

fn change_hash(sum: &mut LtHash, payer: Option<&Pubkey>, program: &Pubkey, old: u64, new: u64) {
    let term = |count: u64| {
        with_thread_hasher(|hasher| {
            hasher.reset();
            hasher.write_part(b"holosol/reference-count/v1");
            match payer {
                Some(key) => {
                    hasher.write_part(&[1]);
                    hasher.write_part(key.as_ref());
                }
                None => hasher.write_part(&[0]),
            }
            hasher.write_part(program.as_ref());
            hasher.write_part(&count.to_le_bytes());
            hasher.finish()
        })
    };
    if old != 0 {
        sum.mix_out(&term(old));
    }
    sum.mix_in(&term(new));
}

impl ReferenceCounts {
    fn for_child(&self, from: Slot, to: Slot) -> Option<Box<Self>> {
        let same_window = from / WINDOW_SLOTS == to / WINDOW_SLOTS;
        if !same_window && self.reward_balances.is_empty() {
            return None;
        }
        let mut child = Self {
            reward_balances: self.reward_balances.clone(),
            reward_hash: self.reward_hash.clone(),
            ..Self::default()
        };
        if same_window {
            child.slow = self.slow.clone();
            child.slow_hash = self.slow_hash.clone();
        }
        Some(Box::new(child))
    }

    fn remember_reward_balance(&mut self, key: Pubkey, balance: RewardBalance) {
        if self.reward_balances.contains_key(&key) {
            return;
        }
        self.reward_balances.insert(key, balance);
        let term = with_thread_hasher(|hasher| {
            hasher.reset();
            hasher.write_part(b"holosol/reward-balance/v1");
            hasher.write_part(key.as_ref());
            hasher.write_part(&balance.lamports.to_le_bytes());
            hasher.write_part(&balance.principal.to_le_bytes());
            hasher.finish()
        });
        self.reward_hash.mix_in(&term);
    }

    fn get(&self, payer: &Pubkey, program: &Pubkey) -> (u64, u64) {
        (
            self.fast.get(program).copied().unwrap_or_default(),
            self.slow
                .get(&(*payer, *program))
                .copied()
                .unwrap_or_default(),
        )
    }

    fn add(&mut self, payer: &Pubkey, program: &Pubkey, increment: u64) {
        if increment == 0 {
            return;
        }
        let (fast, slow) = self.get(payer, program);
        let new_fast = fast.saturating_add(increment);
        let new_slow = slow.saturating_add(increment);
        self.fast.insert(*program, new_fast);
        self.slow.insert((*payer, *program), new_slow);
        change_hash(&mut self.fast_hash, None, program, fast, new_fast);
        change_hash(&mut self.slow_hash, Some(payer), program, slow, new_slow);
    }

    fn bind_hash(&self, domain: &[u8], base: Hash, slot: Slot) -> Hash {
        let counts_hash = hashv(&[
            domain,
            &slot.to_le_bytes(),
            base.as_ref(),
            &self.fast_hash.checksum().0,
            &self.slow_hash.checksum().0,
        ]);
        if self.reward_balances.is_empty() {
            counts_hash
        } else {
            hashv(&[
                b"holosol/reward-balances/v1",
                counts_hash.as_ref(),
                &self.reward_hash.checksum().0,
            ])
        }
    }

    /// Emit sorted entries directly from the immutable snapshot view, without
    /// allocating a second copy of a window's payer/program pairs.
    pub(crate) fn write(&self, stream: &mut dyn Write, slot: Slot) -> io::Result<()> {
        stream.write_all(MAGIC)?;
        stream.write_all(&slot.to_le_bytes())?;
        stream.write_all(&(self.fast.len() as u64).to_le_bytes())?;
        stream.write_all(&(self.slow.len() as u64).to_le_bytes())?;
        for (program, count) in &self.fast {
            stream.write_all(program.as_ref())?;
            stream.write_all(&count.to_le_bytes())?;
        }
        for ((payer, program), count) in &self.slow {
            stream.write_all(payer.as_ref())?;
            stream.write_all(program.as_ref())?;
            stream.write_all(&count.to_le_bytes())?;
        }
        if !self.reward_balances.is_empty() {
            stream.write_all(REWARD_MAGIC)?;
            stream.write_all(&(self.reward_balances.len() as u64).to_le_bytes())?;
            for (key, balance) in &self.reward_balances {
                stream.write_all(key.as_ref())?;
                stream.write_all(&balance.lamports.to_le_bytes())?;
                stream.write_all(&balance.principal.to_le_bytes())?;
            }
        }
        Ok(())
    }

    /// Legacy manifests end immediately after block_id. A tagged trailer is
    /// mandatory for active banks, including when both maps are still empty.
    pub(crate) fn read(stream: &mut impl BufRead, slot: Slot) -> io::Result<Option<Box<Self>>> {
        if stream.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let invalid = |why| io::Error::new(io::ErrorKind::InvalidData, why);
        fn bytes<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
            let mut buf = [0; N];
            r.read_exact(&mut buf)?;
            Ok(buf)
        }
        if bytes::<8>(stream)? != *MAGIC || u64::from_le_bytes(bytes(stream)?) != slot {
            return Err(invalid("invalid reference-count snapshot version or slot"));
        }
        let fast = u64::from_le_bytes(bytes(stream)?);
        let slow = u64::from_le_bytes(bytes(stream)?);
        if fast
            .checked_mul(40)
            .and_then(|n| n.checked_add(slow.checked_mul(72)?))
            .is_none_or(|size| {
                size > agave_snapshots::hardened_unpack::MAX_SNAPSHOT_ARCHIVE_UNPACKED_ACTUAL_SIZE
            })
        {
            return Err(invalid("reference table exceeds snapshot archive limit"));
        }
        // Reading each record before allocating its entry also bounds memory
        // by actual input when a truncated file advertises a huge count.
        let mut counts = Box::new(Self::default());
        let mut last = None;
        for _ in 0..fast {
            let program = Pubkey::new_from_array(bytes(stream)?);
            let count = u64::from_le_bytes(bytes(stream)?);
            if count == 0 || last.is_some_and(|key| key >= program) {
                return Err(invalid("noncanonical fast reference count"));
            }
            counts.fast.insert(program, count);
            change_hash(&mut counts.fast_hash, None, &program, 0, count);
            last = Some(program);
        }
        let mut last = None;
        for _ in 0..slow {
            let payer = Pubkey::new_from_array(bytes(stream)?);
            let program = Pubkey::new_from_array(bytes(stream)?);
            let count = u64::from_le_bytes(bytes(stream)?);
            let key = (payer, program);
            if count == 0 || last.is_some_and(|previous| previous >= key) {
                return Err(invalid("noncanonical slow reference count"));
            }
            counts.slow.insert(key, count);
            change_hash(&mut counts.slow_hash, Some(&payer), &program, 0, count);
            last = Some(key);
        }
        if !stream.fill_buf()?.is_empty() {
            if bytes::<8>(stream)? != *REWARD_MAGIC {
                return Err(invalid("invalid reward-balance snapshot version"));
            }
            let len = u64::from_le_bytes(bytes(stream)?);
            let maximum =
                agave_snapshots::hardened_unpack::MAX_SNAPSHOT_ARCHIVE_UNPACKED_ACTUAL_SIZE;
            if len == 0 || len > maximum / 48 {
                return Err(invalid("invalid reward-balance table length"));
            }
            let mut last = None;
            for _ in 0..len {
                let key = Pubkey::new_from_array(bytes(stream)?);
                let lamports = u64::from_le_bytes(bytes(stream)?);
                let principal = u64::from_le_bytes(bytes(stream)?);
                if last.is_some_and(|previous| previous >= key) {
                    return Err(invalid("noncanonical reward balance"));
                }
                counts.remember_reward_balance(
                    key,
                    RewardBalance {
                        lamports,
                        principal,
                    },
                );
                last = Some(key);
            }
        }
        if !stream.fill_buf()?.is_empty() {
            return Err(invalid("trailing bytes after reference-count snapshot"));
        }
        Ok(Some(counts))
    }
}

impl Bank {
    pub(super) fn remember_reward_balance(&self, key: Pubkey, lamports: u64, principal: u64) {
        self.reference_counts
            .write()
            .unwrap()
            .get_or_insert_with(Default::default)
            .remember_reward_balance(
                key,
                RewardBalance {
                    lamports,
                    principal,
                },
            );
    }

    pub(super) fn reference_reward_balances(&self) -> OrdMap<Pubkey, RewardBalance> {
        self.reference_counts
            .read()
            .unwrap()
            .as_deref()
            .map(|state| state.reward_balances.clone())
            .unwrap_or_default()
    }

    pub(super) fn clear_reference_reward_balances(&mut self) {
        if let Some(state) = self.reference_counts.get_mut().unwrap().as_deref_mut() {
            state.reward_balances.clear();
            state.reward_hash = LtHash::identity();
        }
    }

    pub fn reference_counts(&self, payer: &Pubkey, program: &Pubkey) -> (u64, u64) {
        self.reference_counts
            .read()
            .unwrap()
            .as_deref()
            .map_or((0, 0), |counts| counts.get(payer, program))
    }

    pub(crate) fn record_references(&self, payer: &Pubkey, refs: &[(Pubkey, u64)]) {
        if refs.is_empty() || !self.requires_program_write_locks() {
            return;
        }
        let mut guard = self.reference_counts.write().unwrap();
        let counts = guard.get_or_insert_with(Default::default);
        for (program, increment) in refs {
            counts.add(payer, program, *increment);
        }
    }

    pub(super) fn child_reference_counts(&self, slot: Slot) -> Option<Box<ReferenceCounts>> {
        self.reference_counts
            .read()
            .unwrap()
            .as_deref()
            .and_then(|counts| counts.for_child(self.slot(), slot))
    }

    pub(super) fn reference_snapshot(&self) -> Option<Box<ReferenceCounts>> {
        self.requires_program_write_locks().then(|| {
            self.reference_counts
                .read()
                .unwrap()
                .clone()
                .unwrap_or_default()
        })
    }

    pub(super) fn bind_reference_counts(&self, domain: &[u8], base: Hash) -> Hash {
        if !self.requires_program_write_locks() {
            return base;
        }
        self.reference_counts
            .read()
            .unwrap()
            .as_deref()
            .map_or_else(
                || ReferenceCounts::default().bind_hash(domain, base, self.slot()),
                |counts| counts.bind_hash(domain, base, self.slot()),
            )
    }
}

#[cfg(all(test, unix))]
mod bench;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_reward_baselines_cross_ordinal_windows_and_commit_snapshot_values() {
        let key = Pubkey::new_unique();
        let parent = ReferenceCounts::default();
        let mut state = parent.clone();
        let balance = RewardBalance {
            lamports: 23,
            principal: 17,
        };
        state.remember_reward_balance(key, balance);
        state.remember_reward_balance(
            key,
            RewardBalance {
                lamports: 99,
                principal: 90,
            },
        );
        let child = state.for_child(WINDOW_SLOTS - 1, WINDOW_SLOTS).unwrap();
        assert_eq!(child.reward_balances.get(&key), Some(&balance));
        assert!(parent.reward_balances.is_empty());
        let mut bytes = Vec::new();
        child.write(&mut bytes, WINDOW_SLOTS).unwrap();
        let read = |data: &[u8]| {
            ReferenceCounts::read(&mut &data[..], WINDOW_SLOTS)
                .unwrap()
                .unwrap()
        };
        assert_eq!(read(&bytes), child);
        let commit = child.bind_hash(b"bank", Hash::default(), WINDOW_SLOTS);
        *bytes.last_mut().unwrap() ^= 1;
        assert_ne!(
            read(&bytes).bind_hash(b"bank", Hash::default(), WINDOW_SLOTS),
            commit
        );
    }

    #[test]
    fn snapshot_rebuilds_incremental_commitment_and_forks_share_only_prior_slow_counts() {
        let (payer, program) = (Pubkey::new_unique(), Pubkey::new_unique());
        let mut parent = ReferenceCounts::default();
        parent.add(&payer, &program, 3);
        assert!(parent.for_child(WINDOW_SLOTS - 1, WINDOW_SLOTS).is_none());
        let mut child = *parent.for_child(5, 7).unwrap();
        assert_eq!(child.get(&payer, &program), (0, 3));
        child.add(&payer, &program, 2);
        assert_eq!(child.get(&payer, &program), (2, 5));
        assert_eq!(parent.get(&payer, &program), (3, 3));
        let mut snapshot = Vec::new();
        child.write(&mut snapshot, 7).unwrap();
        assert_eq!(
            ReferenceCounts::read(&mut &snapshot[..], 7)
                .unwrap()
                .as_deref(),
            Some(&child)
        );
        assert!(ReferenceCounts::read(&mut &snapshot[..], 8).is_err());
        assert!(ReferenceCounts::read(&mut &snapshot[..snapshot.len() - 1], 7).is_err());
        assert_eq!(ReferenceCounts::read(&mut &[][..], 7).unwrap(), None);
        let mut corrupt = snapshot.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        let other = ReferenceCounts::read(&mut &corrupt[..], 7)
            .unwrap()
            .unwrap();
        assert_ne!(
            child.bind_hash(b"bank", Hash::default(), 7),
            other.bind_hash(b"bank", Hash::default(), 7)
        );
    }
}
