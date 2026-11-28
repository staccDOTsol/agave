//! Causal diamonds: everything between the root and a tip.
//!
//! The root is the last slot that cannot be undone. Above it, every block is a
//! set of relations that may or may not come to pass, depending on which fork
//! is finalized. Moving the root forward precipitates the relations on the
//! chosen fork into the screen, where they are irreversible, and evicts every
//! fork that does not descend from the new root.

use {
    crate::{
        screen::{relations_term, LtHash, Screen},
        site::Site,
        Slot,
    },
    std::{collections::HashMap, fmt},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    /// block -> parent block
    Parent = 0,
    /// signer -> transaction
    Signs = 1,
    /// fee payer -> transaction, weighted by the fee
    Pays = 2,
    /// transaction -> account it may write
    Writes = 3,
    /// transaction -> account it may only read
    Reads = 4,
    /// transaction -> program it invokes
    Invokes = 5,
}

impl Kind {
    fn from_u8(byte: u8) -> Option<Self> {
        [
            Self::Parent,
            Self::Signs,
            Self::Pays,
            Self::Writes,
            Self::Reads,
            Self::Invokes,
        ]
        .into_iter()
        .find(|kind| *kind as u8 == byte)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Relation {
    pub kind: Kind,
    pub from: Site,
    pub to: Site,
    pub weight: u64,
}

impl Relation {
    /// Bytes in a relation, at rest and as hashed into its term.
    pub const BYTES: usize = 1 + 32 + 32 + 8;

    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut bytes = [0u8; Self::BYTES];
        bytes[0] = self.kind as u8;
        bytes[1..33].copy_from_slice(&self.from.0);
        bytes[33..65].copy_from_slice(&self.to.0);
        bytes[65..].copy_from_slice(&self.weight.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        Some(Self {
            kind: Kind::from_u8(bytes[0])?,
            from: Site(bytes[1..33].try_into().ok()?),
            to: Site(bytes[33..65].try_into().ok()?),
            weight: u64::from_le_bytes(bytes[65..].try_into().ok()?),
        })
    }
}

struct Block {
    parent: Slot,
    relations: Vec<Relation>,
    /// The sum of the relations' terms: what the block adds to the screen.
    term: LtHash,
}

/// A pending block, as the diamond holds it.
pub struct Pending<'a> {
    pub slot: Slot,
    pub parent: Slot,
    pub relations: &'a [Relation],
    /// The block's boundary: the sum of its relations' terms.
    pub term: &'a LtHash,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Precipitation {
    /// Blocks that became irreversible.
    pub blocks: usize,
    /// Their relations, now part of the screen.
    pub relations: usize,
    /// Blocks on forks that can no longer be reached.
    pub evicted_blocks: usize,
    pub evicted_relations: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DiamondError {
    /// The block is at or below the root.
    BelowRoot(Slot),
    /// The block's parent is neither the root nor a known block.
    Orphan {
        slot: Slot,
        parent: Slot,
    },
    /// The slot is not a known block above the root.
    Unknown(Slot),
    Duplicate(Slot),
}

impl fmt::Display for DiamondError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BelowRoot(slot) => write!(f, "slot {slot} is at or below the root"),
            Self::Orphan { parent, .. } => write!(f, "its parent {parent} is not held"),
            Self::Unknown(slot) => write!(f, "slot {slot} is not a pending block"),
            Self::Duplicate(slot) => write!(f, "slot {slot} is already held"),
        }
    }
}

pub struct Diamond {
    root: Slot,
    /// The relations that have precipitated.
    screen: Screen,
    /// Blocks above the root, on every fork.
    pending: HashMap<Slot, Block>,
}

impl Diamond {
    pub fn new(root: Slot) -> Self {
        Self::restore(root, Screen::default())
    }

    /// A diamond whose root already carries `screen`.
    pub fn restore(root: Slot, screen: Screen) -> Self {
        Self {
            root,
            screen,
            pending: HashMap::new(),
        }
    }

    pub fn root(&self) -> Slot {
        self.root
    }

    pub fn pending_blocks(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_block(&self, slot: Slot) -> Option<Pending<'_>> {
        self.pending.get(&slot).map(|block| Pending {
            slot,
            parent: block.parent,
            relations: &block.relations,
            term: &block.term,
        })
    }

    /// A finalized block can replace a confirmed block at exactly the same
    /// slot. Every descendant of that version names the old blockhash.
    pub fn discard_branch(&mut self, slot: Slot) -> usize {
        let mut discarded = std::collections::HashSet::from([slot]);
        for block in self.pending() {
            if discarded.contains(&block.parent) {
                discarded.insert(block.slot);
            }
        }
        let before = self.pending.len();
        self.pending.retain(|slot, _| !discarded.contains(slot));
        before - self.pending.len()
    }

    /// The pending blocks on every fork, oldest first.
    pub fn pending(&self) -> Vec<Pending<'_>> {
        let mut pending: Vec<_> = self
            .pending
            .iter()
            .map(|(slot, block)| Pending {
                slot: *slot,
                parent: block.parent,
                relations: &block.relations,
                term: &block.term,
            })
            .collect();
        pending.sort_unstable_by_key(|block| block.slot);
        pending
    }

    /// The screen at the root.
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The newest pending block at or below `slot`.
    pub fn pending_at_or_below(&self, slot: Slot) -> Option<Slot> {
        self.pending
            .keys()
            .copied()
            .filter(|pending| *pending <= slot)
            .max()
    }

    /// Adds a block on top of the root or of a pending block.
    pub fn extend(
        &mut self,
        slot: Slot,
        parent: Slot,
        relations: Vec<Relation>,
    ) -> Result<(), DiamondError> {
        if slot <= self.root {
            return Err(DiamondError::BelowRoot(slot));
        }
        if parent >= slot || (parent != self.root && !self.pending.contains_key(&parent)) {
            return Err(DiamondError::Orphan { slot, parent });
        }
        if self.pending.contains_key(&slot) {
            return Err(DiamondError::Duplicate(slot));
        }
        let term = relations_term(&relations);
        self.pending.insert(
            slot,
            Block {
                parent,
                relations,
                term,
            },
        );
        Ok(())
    }

    /// The pending slots from just above the root up to `tip`.
    fn path(&self, tip: Slot) -> Result<Vec<Slot>, DiamondError> {
        let mut path = Vec::new();
        let mut slot = tip;
        while slot != self.root {
            let block = self.pending.get(&slot).ok_or(DiamondError::Unknown(tip))?;
            path.push(slot);
            slot = block.parent;
        }
        path.reverse();
        Ok(path)
    }

    /// The screen as it would be if `tip` were finalized.
    pub fn screen_at(&self, tip: Slot) -> Result<Screen, DiamondError> {
        let mut screen = self.screen.clone();
        for slot in self.path(tip)? {
            screen.nonlocal.mix_in(&self.pending[&slot].term);
        }
        Ok(screen)
    }

    /// Moves the root to `new_root`, a pending block.
    pub fn precipitate(&mut self, new_root: Slot) -> Result<Precipitation, DiamondError> {
        let path = self.path(new_root)?;
        let mut report = Precipitation::default();
        for slot in path {
            let block = self.pending.remove(&slot).expect("on the path");
            self.screen.nonlocal.mix_in(&block.term);
            report.blocks += 1;
            report.relations += block.relations.len();
        }
        self.root = new_root;

        // What survives descends from the new root.
        let mut descends: HashMap<Slot, bool> = HashMap::new();
        let mut slots: Vec<Slot> = self.pending.keys().copied().collect();
        slots.sort_unstable();
        for slot in slots {
            let parent = self.pending[&slot].parent;
            let keep = parent == new_root || descends.get(&parent).copied().unwrap_or(false);
            descends.insert(slot, keep);
            if !keep {
                let block = self.pending.remove(&slot).expect("listed");
                report.evicted_blocks += 1;
                report.evicted_relations += block.relations.len();
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relation(n: u8) -> Relation {
        Relation {
            kind: Kind::Writes,
            from: Site([n; 32]),
            to: Site([n.wrapping_add(1); 32]),
            weight: n as u64,
        }
    }

    #[test]
    fn a_relation_is_its_bytes() {
        let relation = Relation {
            kind: Kind::Pays,
            from: Site([1; 32]),
            to: Site([2; 32]),
            weight: 0x0102_0304_0506_0708,
        };
        let bytes = relation.to_bytes();
        assert_eq!(bytes[0], 2);
        assert_eq!(bytes[65..], [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(Relation::from_bytes(&bytes), Some(relation));
        let mut unknown = bytes;
        unknown[0] = 6;
        assert_eq!(Relation::from_bytes(&unknown), None);
        assert_eq!(Relation::from_bytes(&bytes[1..]), None);
    }

    #[test]
    fn rooting_precipitates_one_fork_and_evicts_the_rest() {
        // 10 - 11 - 12 - 14
        //        \- 13 - 15
        let mut diamond = Diamond::new(10);
        diamond.extend(11, 10, vec![relation(1)]).unwrap();
        diamond.extend(12, 11, vec![relation(2)]).unwrap();
        diamond
            .extend(13, 11, vec![relation(3), relation(4)])
            .unwrap();
        diamond.extend(14, 12, vec![relation(5)]).unwrap();
        diamond.extend(15, 13, vec![relation(6)]).unwrap();

        assert_eq!(
            diamond.extend(16, 99, vec![]),
            Err(DiamondError::Orphan {
                slot: 16,
                parent: 99
            })
        );
        assert_eq!(
            diamond.extend(10, 9, vec![]),
            Err(DiamondError::BelowRoot(10))
        );
        assert_eq!(
            diamond.extend(12, 11, vec![]),
            Err(DiamondError::Duplicate(12))
        );
        let held: Vec<_> = diamond
            .pending()
            .iter()
            .map(|block| (block.slot, block.parent))
            .collect();
        assert_eq!(held, [(11, 10), (12, 11), (13, 11), (14, 12), (15, 13)]);

        // Two tips, two possible screens, neither of them real yet.
        let via_14 = diamond.screen_at(14).unwrap();
        let via_15 = diamond.screen_at(15).unwrap();
        assert!(via_14 != via_15);
        assert!(*diamond.screen() == Screen::default());

        let report = diamond.precipitate(12).unwrap();
        assert_eq!(
            report,
            Precipitation {
                blocks: 2,
                relations: 2,
                evicted_blocks: 2,
                evicted_relations: 3,
            }
        );
        assert_eq!(diamond.root(), 12);
        assert_eq!(diamond.pending_blocks(), 1);
        assert_eq!(diamond.screen_at(15), Err(DiamondError::Unknown(15)));

        // Rooting the rest reaches exactly the screen that fork promised.
        diamond.precipitate(14).unwrap();
        assert!(*diamond.screen() == via_14);
        assert_eq!(diamond.precipitate(14), Ok(Precipitation::default()));
    }

    #[test]
    fn a_restored_diamond_goes_on_as_the_first_would() {
        let mut first = Diamond::new(10);
        first.extend(11, 10, vec![relation(1)]).unwrap();
        first.precipitate(11).unwrap();
        first.extend(12, 11, vec![relation(2)]).unwrap();

        let mut second = Diamond::restore(first.root(), first.screen().clone());
        for block in first.pending() {
            second
                .extend(block.slot, block.parent, block.relations.to_vec())
                .unwrap();
        }
        for diamond in [&mut first, &mut second] {
            diamond.extend(13, 12, vec![relation(3)]).unwrap();
            diamond.precipitate(13).unwrap();
        }
        assert_eq!(first.screen(), second.screen());
        assert!(*first.screen() != Screen::default());
    }
}
