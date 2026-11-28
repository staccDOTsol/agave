//! Bytes as points of E8 x E8.
//!
//! E8 is Construction A of the extended Hamming code H8 = [8,4,4]:
//! `E8 = { x in Z^8 : x mod 2 in H8 }` (norm scaled by 2). A nibble picks a
//! codeword of H8, which is a class of E8 mod 2Z^8.
//!
//! Each nibble `n_j` of a byte string becomes one point of E8 x E8:
//!
//! - the local word `H8(n_j)`: what the nibble is;
//! - the relation word `H8(n_j ^ n_{j-1})`: how it differs from its
//!   predecessor, cyclically, so the string has no first element.
//!
//! The relation words alone determine the string up to one of 16 global
//! translations, so one anchor nibble recovers everything
//! ([`decode_relations`]). With both words, a point whose local word is
//! destroyed is rebuilt from its two relations ([`decode`]).
//!
//! The cost is 4 bytes stored per byte. This is the archival and wire form,
//! not the hot path.

/// The 16 codewords of H8 as RM(1,3): bit `p` of the word for nibble
/// `a3 a2 a1 a0` is `a0 ^ a1*p0 ^ a2*p1 ^ a3*p2`.
const H8: [u8; 16] = {
    let mut table = [0u8; 16];
    let mut nibble = 0;
    while nibble < 16 {
        let mut word = 0u8;
        let mut p = 0;
        while p < 8 {
            let bit = (nibble & 1)
                ^ ((nibble >> 1) & 1) * (p & 1)
                ^ ((nibble >> 2) & 1) * ((p >> 1) & 1)
                ^ ((nibble >> 3) & 1) * ((p >> 2) & 1);
            word |= (bit as u8) << p;
            p += 1;
        }
        table[nibble] = word;
        nibble += 1;
    }
    table
};

// Only exact codewords have a nibble in this inverse table.
const EXACT_NIBBLE: [u8; 256] = {
    let mut table = [u8::MAX; 256];
    let mut nibble = 0;
    while nibble < H8.len() {
        table[H8[nibble] as usize] = nibble as u8;
        nibble += 1;
    }
    table
};

/// What a received word decodes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Word {
    /// A codeword, or one bit away from exactly one.
    Nibble { value: u8, corrected: bool },
    /// Two bits away from several codewords: detected, not correctable.
    Erased,
}

fn decode_word(word: u8) -> Word {
    for (value, code) in H8.iter().enumerate() {
        match (word ^ code).count_ones() {
            0 => {
                return Word::Nibble {
                    value: value as u8,
                    corrected: false,
                }
            }
            1 => {
                return Word::Nibble {
                    value: value as u8,
                    corrected: true,
                }
            }
            _ => {}
        }
    }
    Word::Erased
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Repairs {
    /// Words with a single flipped bit, corrected inside the word.
    pub corrected: usize,
    /// Points whose value came from their relations, not their local word.
    pub rebuilt: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoloError {
    /// The encoding is not a whole number of points per byte.
    Length(usize),
    /// Nibble `0` could not be recovered from its local word or relations.
    Lost(usize),
    /// The relation into nibble `0` contradicts the recovered points.
    Inconsistent(usize),
}

impl std::fmt::Display for HoloError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length(len) => write!(f, "{len} bytes is not a whole number of points"),
            Self::Lost(j) => write!(f, "nibble {j} is unrecoverable"),
            Self::Inconsistent(j) => write!(f, "relation into nibble {j} does not hold"),
        }
    }
}

#[cfg(test)]
fn nibbles(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|b| [b >> 4, b & 0xf]).collect()
}

fn bytes_of(nibbles: &[u8]) -> Vec<u8> {
    nibbles.chunks(2).map(|n| n[0] << 4 | n[1]).collect()
}

// The incoming relation is the high local word XOR the previous low word.
// The remaining three bytes depend only on the current input byte.
const BYTE_POINTS: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let high = H8[i >> 4];
        let low = H8[i & 15];
        table[i] = u32::from_le_bytes([high, high, low, low ^ high]);
        i += 1;
    }
    table
};

pub(crate) fn append_points(bytes: &[u8], previous: u8, offset: u8, out: &mut Vec<u8>) -> u8 {
    let mask = u32::from_le_bytes([offset; 4]);
    let mut previous_low = previous & 15;
    out.reserve(bytes.len() * 4);
    for &byte in bytes {
        let incoming = u32::from(H8[usize::from(previous_low)]) << 8;
        let points = BYTE_POINTS[usize::from(byte)] ^ incoming ^ mask;
        out.extend_from_slice(&points.to_le_bytes());
        previous_low = byte & 15;
    }
    previous_low
}

/// Encodes `bytes` as points of E8 x E8: per nibble, local word then relation
/// word.
pub fn encode(bytes: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    append_points(bytes, bytes.last().copied().unwrap_or(0), 0, &mut encoded);
    encoded
}

fn split(points: &[u8]) -> Result<(Vec<Word>, Vec<Word>), HoloError> {
    if points.len() % 4 != 0 {
        return Err(HoloError::Length(points.len()));
    }
    Ok(points
        .chunks(2)
        .map(|point| (decode_word(point[0]), decode_word(point[1])))
        .unzip())
}

fn value(word: Word) -> Option<u8> {
    match word {
        Word::Nibble { value, .. } => Some(value),
        Word::Erased => None,
    }
}

/// Decodes points back to bytes, repairing what the local words and the
/// relations allow between them.
pub fn decode(points: &[u8]) -> Result<(Vec<u8>, Repairs), HoloError> {
    if points.len() % 4 != 0 {
        return Err(HoloError::Length(points.len()));
    }
    if let Some(bytes) = decode_clean(points) {
        return Ok((bytes, Repairs::default()));
    }
    decode_with_repair(points)
}

/// For an undamaged ring every local word belongs to H8, and every relation
/// equals the XOR of its two neighbouring local words, including the wrap.
fn decode_clean(points: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0; points.len() / 4];
    decode_clean_into::<0>(points, &mut out).then_some(out)
}

pub(crate) fn decode_clean_into<const OFFSET: u8>(points: &[u8], out: &mut [u8]) -> bool {
    let pairs = points.chunks_exact(4);
    if pairs.len() != out.len() || !pairs.remainder().is_empty() {
        return false;
    }
    let mut previous = pairs.clone().next_back().map_or(0, |last| last[2]);
    for (pair, byte) in pairs.zip(out) {
        let high = EXACT_NIBBLE[usize::from(pair[0] ^ OFFSET)];
        let low = EXACT_NIBBLE[usize::from(pair[2] ^ OFFSET)];
        if (high | low) > 0xf
            || pair[1] ^ OFFSET != previous ^ pair[0]
            || pair[3] ^ OFFSET != pair[0] ^ pair[2]
        {
            return false;
        }
        *byte = (high << 4) | low;
        previous = pair[2];
    }
    true
}

fn decode_with_repair(points: &[u8]) -> Result<(Vec<u8>, Repairs), HoloError> {
    let (local, relation) = split(points)?;
    let m = local.len();
    let mut repairs = Repairs {
        corrected: local
            .iter()
            .chain(&relation)
            .filter(|word| {
                matches!(
                    word,
                    Word::Nibble {
                        corrected: true,
                        ..
                    }
                )
            })
            .count(),
        rebuilt: 0,
    };
    let local: Vec<_> = local.into_iter().map(value).collect();
    let relation: Vec<_> = relation.into_iter().map(value).collect();
    let (prev, next) = (|j: usize| (j + m - 1) % m, |j: usize| (j + 1) % m);

    // Three witnesses for each point: its local word, and what each neighbor's
    // local word says through the relation between them. Two that agree win.
    let mut out: Vec<Option<u8>> = (0..m)
        .map(|j| {
            let left = local[prev(j)].zip(relation[j]).map(|(n, r)| n ^ r);
            let right = local[next(j)].zip(relation[next(j)]).map(|(n, r)| n ^ r);
            match (local[j], left, right) {
                (_, Some(l), Some(r)) if l == r => Some(l),
                (Some(n), _, _) => Some(n),
                (None, Some(l), None) => Some(l),
                (None, None, Some(r)) => Some(r),
                _ => None,
            }
        })
        .collect();

    // Whatever is still missing follows from a recovered neighbor.
    loop {
        let mut progressed = false;
        for j in 0..m {
            if out[j].is_some() {
                continue;
            }
            let left = out[prev(j)].zip(relation[j]).map(|(n, r)| n ^ r);
            let right = out[next(j)].zip(relation[next(j)]).map(|(n, r)| n ^ r);
            if let Some(n) = left.or(right) {
                out[j] = Some(n);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let mut nibbles = Vec::with_capacity(m);
    for j in 0..m {
        let n = out[j].ok_or(HoloError::Lost(j))?;
        if local[j] != Some(n) {
            repairs.rebuilt += 1;
        }
        nibbles.push(n);
    }
    for j in 0..m {
        if relation[j].is_some_and(|r| r != nibbles[j] ^ nibbles[prev(j)]) {
            return Err(HoloError::Inconsistent(j));
        }
    }
    Ok((bytes_of(&nibbles), repairs))
}

/// Decodes from the relation words alone, given the first nibble. The local
/// words are never read.
pub fn decode_relations(points: &[u8], anchor: u8) -> Result<Vec<u8>, HoloError> {
    let (_, relation) = split(points)?;
    let m = relation.len();
    let mut nibbles = Vec::with_capacity(m);
    for j in 0..m {
        let n = match j {
            0 => anchor & 0xf,
            _ => nibbles[j - 1] ^ value(relation[j]).ok_or(HoloError::Lost(j))?,
        };
        nibbles.push(n);
    }
    // The relations are cyclic, so the last one closes the loop.
    if m > 0 && value(relation[0]).is_some_and(|r| r != nibbles[0] ^ nibbles[m - 1]) {
        return Err(HoloError::Inconsistent(0));
    }
    Ok(bytes_of(&nibbles))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h8_is_the_extended_hamming_code() {
        // Linear, 16 words, minimum distance 4.
        for a in 0..16 {
            for b in 0..16 {
                assert_eq!(H8[a] ^ H8[b], H8[a ^ b]);
                if a != b {
                    assert!((H8[a] ^ H8[b]).count_ones() >= 4);
                }
            }
        }
    }

    #[test]
    fn construction_a_of_h8_is_e8() {
        // E8 is the 8-dimensional lattice with 240 minimal vectors. In this
        // scaling they have norm 4, and nothing nonzero is shorter.
        let mut minimal = 0;
        let mut x = [-2i32; 8];
        'all: loop {
            let parity = x
                .iter()
                .enumerate()
                .fold(0u8, |word, (i, c)| word | ((c & 1) as u8) << i);
            let norm: i32 = x.iter().map(|c| c * c).sum();
            if H8.contains(&parity) && norm != 0 {
                assert!(norm >= 4);
                minimal += usize::from(norm == 4);
            }
            for c in x.iter_mut() {
                if *c < 2 {
                    *c += 1;
                    continue 'all;
                }
                *c = -2;
            }
            break;
        }
        assert_eq!(minimal, 240);
    }

    fn sample() -> Vec<u8> {
        (0..=255u8).chain([0, 0, 255, 255, 7]).collect()
    }

    #[test]
    fn round_trip() {
        for bytes in [vec![], vec![0], vec![0xa5], sample()] {
            let points = encode(&bytes);
            assert_eq!(points.len(), bytes.len() * 4);
            assert_eq!(decode(&points).unwrap(), (bytes, Repairs::default()));
        }
        assert_eq!(decode(&[0, 0, 0]), Err(HoloError::Length(3)));
    }

    #[test]
    fn clean_codec_matches_the_v1_ring_for_all_two_byte_inputs() {
        for input in 0..=u16::MAX {
            let bytes = input.to_be_bytes();
            let values = nibbles(&bytes);
            let original: Vec<u8> = (0..values.len())
                .flat_map(|j| {
                    let previous = values[(j + values.len() - 1) % values.len()];
                    [H8[values[j] as usize], H8[(values[j] ^ previous) as usize]]
                })
                .collect();
            assert_eq!(encode(&bytes), original);
            assert_eq!(decode(&original), decode_with_repair(&original));
        }
    }

    #[test]
    fn every_single_word_substitution_preserves_v1_repairs_and_errors() {
        let original = encode(&[0x31, 0xac, 0xf2]);
        for index in 0..original.len() {
            let mut changed = original.clone();
            for byte in 0..=u8::MAX {
                changed[index] = byte;
                if byte != original[index] {
                    assert!(decode_clean(&changed).is_none());
                }
                assert_eq!(decode(&changed), decode_with_repair(&changed));
            }
        }
    }

    #[test]
    fn single_bit_flips_are_corrected_in_place() {
        let bytes = sample();
        let mut points = encode(&bytes);
        for (i, word) in points.iter_mut().enumerate() {
            *word ^= 1 << (i % 8);
        }
        let (decoded, repairs) = decode(&points).unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(repairs.corrected, points.len());
        assert_eq!(repairs.rebuilt, 0);
    }

    #[test]
    fn the_relations_alone_hold_the_string() {
        let bytes = sample();
        let mut points = encode(&bytes);
        // Destroy every local word.
        for point in points.chunks_mut(2) {
            point[0] = 0b0000_0011;
        }
        assert_eq!(decode_relations(&points, bytes[0] >> 4).unwrap(), bytes);
        // A wrong anchor gives the same string translated, never garbage.
        let shifted = decode_relations(&points, (bytes[0] >> 4) ^ 0x5).unwrap();
        assert!(shifted.iter().zip(&bytes).all(|(s, b)| s ^ b == 0x55));
        // With one local word left, `decode` finds the anchor itself.
        points[0] = encode(&bytes)[0];
        let (decoded, repairs) = decode(&points).unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(repairs.rebuilt, bytes.len() * 2 - 1);
    }

    #[test]
    fn a_wrong_point_is_outvoted_by_its_relations() {
        let bytes = sample();
        let mut points = encode(&bytes);
        // Replace one local word with a different valid codeword.
        points[2 * 40] = H8[(nibbles(&bytes)[40] ^ 0x9) as usize];
        let (decoded, repairs) = decode(&points).unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(repairs.rebuilt, 1);
    }

    #[test]
    fn unrecoverable_damage_is_reported() {
        let bytes = sample();
        let mut points = encode(&bytes);
        // A relation swapped for another valid one, with both neighbors intact.
        points[2 * 10 + 1] ^= H8[3];
        assert_eq!(decode(&points), Err(HoloError::Inconsistent(10)));
        // Everything erased.
        let erased = vec![0b0000_0011; points.len()];
        assert_eq!(decode(&erased), Err(HoloError::Lost(0)));
    }
}
