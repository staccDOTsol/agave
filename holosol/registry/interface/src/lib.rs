//! On-chain interval records consumed by validator, RPC and program clients.
#![no_std]

pub const WINDOW_SLOTS: u64 = 1_512_000;
pub const INTERVAL_MAGIC: &[u8; 8] = b"HOLBEN01";
pub const INTERVAL_LEN: usize = 136;
pub const INTERVAL_SEED: &[u8] = b"beneficiary";
pub const HEAD_SEED: &[u8] = b"registration";
pub const CONSENT_SEED: &[u8] = b"holosol-enroll";

pub const MAX_BASIS_POINTS: u16 = 10_000;

#[derive(Clone, Copy, Debug)]
pub struct Schedule {
    pub floor_basis_points: u16,
    pub cap_basis_points: u16,
    pub free_references: u16,
}

impl Schedule {
    /// The rate for the n-th reference.
    pub fn basis_points(&self, n: u64) -> u16 {
        if n <= u64::from(self.free_references) {
            return 0;
        }
        let raw = u128::from(self.floor_basis_points)
            .saturating_mul(n.into())
            .saturating_mul(n.into());
        raw.min(self.cap_basis_points.min(MAX_BASIS_POINTS).into()) as u16
    }
}

pub const FAST_SCHEDULE: Schedule = Schedule {
    floor_basis_points: 10,
    cap_basis_points: MAX_BASIS_POINTS,
    free_references: 2,
};
pub const SLOW_SCHEDULE: Schedule = Schedule {
    floor_basis_points: 2,
    cap_basis_points: 1000,
    free_references: 16,
};

/// Consensus use: the extra fee on top of `fee`, rounded up.
pub fn surcharge(fee: u64, basis_points: u16) -> u64 {
    (u128::from(fee) * u128::from(basis_points)).div_ceil(MAX_BASIS_POINTS.into()) as u64
}

/// Integer reserve-to-share conversion, rounded down. Weights sum to the supply.
pub fn proportional_share(pool: u64, weight: u64, supply: u64) -> u64 {
    assert!(supply != 0 && weight <= supply);
    (u128::from(pool) * u128::from(weight) / u128::from(supply)) as u64
}

pub fn head_serial(data: &[u8], target: &[u8; 32]) -> Option<u64> {
    if data.len() != 56 || &data[..8] != b"HOLHED01" || &data[8..40] != target {
        return None;
    }
    Some(u64::from_le_bytes(data[40..48].try_into().ok()?))
}

pub fn interval_seeds<'a>(target: &'a [u8; 32], serial_le: &'a [u8; 8]) -> [&'a [u8]; 3] {
    [INTERVAL_SEED, target, serial_le]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interval {
    pub target: [u8; 32],
    pub serial: u64,
    pub start: u64,
    pub exit: u64,
    pub destination: [u8; 32],
    pub withdrawer: [u8; 32],
    pub min_lockup_epoch: u64,
}

impl Interval {
    pub fn is_active(&self, slot: u64) -> bool {
        self.start <= slot && (self.exit == 0 || slot < self.exit)
    }

    pub fn encode(&self) -> [u8; INTERVAL_LEN] {
        let mut out = [0; INTERVAL_LEN];
        out[..8].copy_from_slice(INTERVAL_MAGIC);
        out[8..40].copy_from_slice(&self.target);
        out[40..48].copy_from_slice(&self.serial.to_le_bytes());
        out[48..56].copy_from_slice(&self.start.to_le_bytes());
        out[56..64].copy_from_slice(&self.exit.to_le_bytes());
        out[64..96].copy_from_slice(&self.destination);
        out[96..128].copy_from_slice(&self.withdrawer);
        out[128..].copy_from_slice(&self.min_lockup_epoch.to_le_bytes());
        out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() != INTERVAL_LEN || &data[..8] != INTERVAL_MAGIC {
            return None;
        }
        let number = |i: usize| Some(u64::from_le_bytes(data[i..i + 8].try_into().ok()?));
        let decoded = Self {
            target: data[8..40].try_into().ok()?,
            serial: number(40)?,
            start: number(48)?,
            exit: number(56)?,
            destination: data[64..96].try_into().ok()?,
            withdrawer: data[96..128].try_into().ok()?,
            min_lockup_epoch: number(128)?,
        };
        if decoded.start == 0
            || (decoded.exit != 0
                && (decoded.exit <= decoded.start || decoded.exit % WINDOW_SLOTS != 0))
        {
            return None;
        }
        Some(decoded)
    }
}

/// Validate the common StakeStateV2 meta prefix after checking account ownership.
pub fn stake_matches(data: &[u8], withdrawer: &[u8; 32], min_epoch: u64) -> bool {
    let Some(meta) = data.get(..124) else {
        return false;
    };
    let initialized = meta[..4] == 1u32.to_le_bytes() || meta[..4] == 2u32.to_le_bytes();
    let epoch = u64::from_le_bytes(meta[84..92].try_into().expect("eight bytes"));
    initialized
        && &meta[44..76] == withdrawer
        && epoch >= min_epoch
        && (min_epoch == 0 || meta[92..124] == [0; 32])
}

pub fn exit_slot(now: u64) -> Option<u64> {
    (now / WINDOW_SLOTS)
        .checked_add(2)?
        .checked_mul(WINDOW_SLOTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_and_layout_are_stable() {
        let trial = Interval {
            target: [3; 32],
            serial: 6,
            start: 17,
            exit: WINDOW_SLOTS * 2,
            destination: [4; 32],
            withdrawer: [5; 32],
            min_lockup_epoch: 21,
        };
        let bytes = trial.encode();
        assert_eq!(&bytes[..8], b"HOLBEN01");
        assert_eq!(&bytes[64..96], &[4; 32]);
        assert_eq!(Interval::decode(&bytes), Some(trial.clone()));
        assert!(!trial.is_active(16));
        assert!(trial.is_active(17));
        assert!(!trial.is_active(trial.exit));
        assert!(Interval::decode(&bytes[1..]).is_none());
    }
}
