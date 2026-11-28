//! The screen: the boundary that commits to everything in the bulk.
//!
//! A lattice hash is a sum of per-item vectors in `(Z / 2^16)^1024`, so the
//! commitment to a set is updated by adding and subtracting differences, never
//! by rereading the set. This is the construction Solana uses for its accounts
//! hash.
//!
//! The screen has two factors:
//!
//! - `local`: one term per account, hashed the way Solana hashes an account, so
//!   it is the cluster's accounts lattice hash when fed the same accounts;
//! - `nonlocal`: one term per relation between sites. Solana has no
//!   counterpart; it is this client's own commitment.

use crate::{diamond::Relation, site::Site};

const ELEMENTS: usize = 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct LtHash(Box<[u16; ELEMENTS]>);

impl std::fmt::Debug for LtHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LtHash({})", self.checksum())
    }
}

impl Default for LtHash {
    fn default() -> Self {
        Self(Box::new([0; ELEMENTS]))
    }
}

impl LtHash {
    /// Bytes in a lattice hash at rest.
    pub const BYTES: usize = ELEMENTS * 2;

    /// The hash of one item: BLAKE3 in XOF mode over its parts.
    pub fn of(parts: &[&[u8]]) -> Self {
        let mut hasher = blake3::Hasher::new();
        for part in parts {
            hasher.update(part);
        }
        let mut bytes = [0u8; Self::BYTES];
        hasher.finalize_xof().fill(&mut bytes);
        Self::from_bytes(&bytes).expect("the right length")
    }

    /// The elements, each little-endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|e| e.to_le_bytes()).collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        let mut hash = Self::default();
        for (element, pair) in hash.0.iter_mut().zip(bytes.chunks_exact(2)) {
            *element = u16::from_le_bytes([pair[0], pair[1]]);
        }
        Some(hash)
    }

    pub fn mix_in(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a = a.wrapping_add(*b);
        }
    }

    pub fn mix_out(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a = a.wrapping_sub(*b);
        }
    }

    /// 32 bytes standing for the whole vector.
    pub fn checksum(&self) -> Site {
        Site::of(&self.to_bytes())
    }
}

/// An account's term in the local factor. Empty accounts contribute nothing.
pub fn account_term(
    address: &Site,
    lamports: u64,
    data: &[u8],
    executable: bool,
    owner: &Site,
) -> LtHash {
    if lamports == 0 {
        return LtHash::default();
    }
    LtHash::of(&[
        &lamports.to_le_bytes(),
        data,
        &[executable as u8],
        &owner.0,
        &address.0,
    ])
}

/// A relation's term in the non-local factor: the hash of the bytes it is
/// kept as at rest.
pub fn relation_term(relation: &Relation) -> LtHash {
    LtHash::of(&[&relation.to_bytes()])
}

/// The sum of the terms of `relations`: what a block adds to the non-local
/// factor.
pub fn relations_term(relations: &[Relation]) -> LtHash {
    let mut sum = LtHash::default();
    for relation in relations {
        sum.mix_in(&relation_term(relation));
    }
    sum
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub local: LtHash,
    pub nonlocal: LtHash,
}

impl Screen {
    pub fn relate(&mut self, relation: &Relation) {
        self.nonlocal.mix_in(&relation_term(relation));
    }

    pub fn unrelate(&mut self, relation: &Relation) {
        self.nonlocal.mix_out(&relation_term(relation));
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::diamond::Kind};

    #[test]
    fn the_boundary_tracks_differences() {
        let [a, b, owner] = [1u8, 2, 3].map(|n| Site([n; 32]));
        let before = account_term(&a, 10, b"old", false, &owner);
        let after = account_term(&a, 10, b"new", false, &owner);
        let other = account_term(&b, 5, b"", true, &owner);

        // Built from scratch.
        let mut scratch = LtHash::default();
        scratch.mix_in(&after);
        scratch.mix_in(&other);

        // Reached by a difference, in another order.
        let mut updated = LtHash::default();
        updated.mix_in(&other);
        updated.mix_in(&before);
        updated.mix_out(&before);
        updated.mix_in(&after);

        assert!(scratch == updated);
        assert_eq!(scratch.checksum(), updated.checksum());
        assert_ne!(scratch.checksum(), LtHash::default().checksum());
        assert!(account_term(&a, 0, b"gone", false, &owner) == LtHash::default());
    }

    #[test]
    fn matches_agave() {
        // The identity checksum asserted in agave's lattice-hash tests.
        assert_eq!(
            LtHash::default().checksum().to_string(),
            "DoL6fvKuTpTQCyUh83NxQw2ewKzWYtq9gsTKp1eQiGC2"
        );
        // The first elements of agave's lattice hash of "hello".
        let hello = LtHash::of(&[b"hello"]);
        assert_eq!(hello.0[..4], [0x8fea, 0x3d16, 0x86b3, 0x9282]);
    }

    #[test]
    fn a_lattice_hash_is_its_bytes() {
        let hash = LtHash::of(&[b"hello"]);
        let bytes = hash.to_bytes();
        assert_eq!(bytes.len(), LtHash::BYTES);
        assert_eq!(bytes[..4], [0xea, 0x8f, 0x16, 0x3d]);
        assert_eq!(LtHash::from_bytes(&bytes), Some(hash));
        assert_eq!(LtHash::from_bytes(&bytes[1..]), None);
    }

    #[test]
    fn a_block_adds_the_sum_of_its_relations() {
        let relations: Vec<Relation> = (1..4)
            .map(|n| Relation {
                kind: Kind::Reads,
                from: Site([n; 32]),
                to: Site([n + 1; 32]),
                weight: n as u64,
            })
            .collect();
        let mut screen = Screen::default();
        for relation in &relations {
            screen.relate(relation);
        }
        assert_eq!(screen.nonlocal, relations_term(&relations));
        assert_eq!(relations_term(&[]), LtHash::default());
    }

    #[test]
    fn relations_cancel() {
        let relation = Relation {
            kind: Kind::Writes,
            from: Site([1; 32]),
            to: Site([2; 32]),
            weight: 7,
        };
        let mut screen = Screen::default();
        screen.relate(&relation);
        assert!(screen != Screen::default());
        assert!(screen.local == LtHash::default());
        screen.unrelate(&relation);
        assert!(screen == Screen::default());
    }
}
