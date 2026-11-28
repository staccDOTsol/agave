//! A holo file: bytes at rest as rings of points.
//!
//! The payload is cut into records. Each record, followed by a checksum of
//! itself, is one ring of E8 x E8 points (see [`crate::e8`]): inside a ring a
//! damaged point is rebuilt from its relations to its neighbors. Records are
//! grouped, and every group has one more ring holding the sum of its records,
//! so a ring that is lost outright is rebuilt from its relation to the rest of
//! its group. The code is linear at every level, which is what makes a sum of
//! rings a ring.
//!
//! Groups are interleaved on the medium: the first ring of every group, then
//! the second of every group, and so on. Neighbors therefore belong to
//! different groups, and a hole that touches fewer rings than there are full
//! groups costs each group one ring at most, which its sum gives back.
//!
//! Every stored byte is offset by a word as far from the code as a word can
//! be, so blank media, all zeros or all ones, never reads as data.
//!
//! The header, which names the payload's length and hash, is stored at both
//! ends. With groups of sixteen a file costs about 4.4 bytes per byte.

pub mod pack;

use {crate::e8, std::fmt};

const MAGIC: &[u8; 4] = b"HOLO";
const VERSION: u8 = 1;
/// Bytes in the header record.
const HEADER: usize = 62;
/// Bytes a record gains as a ring: its checksum.
const CHECK: usize = 2;
/// Stored bytes per byte in a ring.
const EXPANSION: usize = 4;
/// Stored bytes in a header ring.
const HEADER_RING: usize = (HEADER + CHECK) * EXPANSION;
/// What every stored byte is offset by: two bits from the nearest codeword.
const OFFSET: u8 = 0b0000_0011;

/// CRC-16/XMODEM. It is linear: the checksum of a sum of records is the sum of
/// their checksums, so a sum ring checks out like any other.
fn crc16(bytes: &[u8]) -> u16 {
    // Table n advances one input byte through n additional zero bytes.
    const TABLE: [[u16; 256]; 8] = {
        let mut table = [[0; 256]; 8];
        let mut i = 0;
        while i < 256 {
            let mut crc = (i as u16) << 8;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 0x8000 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x1021
                };
                bit += 1;
            }
            table[0][i] = crc;
            i += 1;
        }
        let mut depth = 1;
        while depth < 8 {
            let mut i = 0;
            while i < 256 {
                let crc = table[depth - 1][i];
                table[depth][i] = (crc << 8) ^ table[0][(crc >> 8) as usize];
                i += 1;
            }
            depth += 1;
        }
        table
    };
    let mut crc = 0u16;
    let mut chunks = bytes.chunks_exact(8);
    for block in &mut chunks {
        let [hi, lo] = crc.to_be_bytes();
        crc = TABLE[7][usize::from(block[0] ^ hi)]
            ^ TABLE[6][usize::from(block[1] ^ lo)]
            ^ TABLE[5][usize::from(block[2])]
            ^ TABLE[4][usize::from(block[3])]
            ^ TABLE[3][usize::from(block[4])]
            ^ TABLE[2][usize::from(block[5])]
            ^ TABLE[1][usize::from(block[6])]
            ^ TABLE[0][usize::from(block[7])];
    }
    chunks.remainder().iter().fold(crc, |crc, byte| {
        (crc << 8) ^ TABLE[0][usize::from((crc >> 8) as u8 ^ byte)]
    })
}

/// Include the checksum in the cyclic relation across the end of the record.
fn append_ring(record: &[u8], out: &mut Vec<u8>) {
    let check = crc16(record).to_be_bytes();
    let last = e8::append_points(record, check[1], OFFSET, out);
    e8::append_points(&check, last, OFFSET, out);
}

#[cfg(test)]
fn ring(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    append_ring(record, &mut out);
    out
}

/// Reads a ring back. `None` if it is beyond repair or its checksum fails.
fn unring(stored: &[u8], repairs: &mut e8::Repairs) -> Option<Vec<u8>> {
    let mut record = vec![0; stored.len() / EXPANSION];
    if !unring_into(stored, &mut record, repairs) {
        return None;
    }
    record.truncate(record.len() - CHECK);
    Some(record)
}

fn unring_into(stored: &[u8], record: &mut [u8], repairs: &mut e8::Repairs) -> bool {
    let Some(len) = record.len().checked_sub(CHECK) else {
        return false;
    };
    let mut fixed = e8::Repairs::default();
    if !e8::decode_clean_into::<OFFSET>(stored, record) {
        let points: Vec<u8> = stored.iter().map(|byte| byte ^ OFFSET).collect();
        let Ok((bytes, ring)) = e8::decode(&points) else {
            return false;
        };
        if bytes.len() != record.len() {
            return false;
        }
        record.copy_from_slice(&bytes);
        fixed = ring;
    }
    if crc16(&record[..len]).to_be_bytes() != record[len..] {
        return false;
    }
    repairs.corrected += fixed.corrected;
    repairs.rebuilt += fixed.rebuilt;
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    /// Payload bytes per record.
    record: usize,
    /// Records per sum ring.
    group: usize,
    /// Payload bytes in the file.
    len: usize,
    /// BLAKE3 of the payload.
    hash: [u8; 32],
}

impl Header {
    fn to_bytes(self) -> [u8; HEADER] {
        let mut bytes = [0u8; HEADER];
        bytes[..4].copy_from_slice(MAGIC);
        bytes[4] = VERSION;
        bytes[5] = self.group as u8;
        bytes[6..8].copy_from_slice(&(self.record as u16).to_le_bytes());
        bytes[8..16].copy_from_slice(&(self.len as u64).to_le_bytes());
        bytes[16..48].copy_from_slice(&self.hash);
        bytes
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != HEADER || &bytes[..4] != MAGIC || bytes[4] != VERSION {
            return None;
        }
        let header = Self {
            group: bytes[5].into(),
            record: u16::from_le_bytes([bytes[6], bytes[7]]).into(),
            len: u64::from_le_bytes(bytes[8..16].try_into().ok()?)
                .try_into()
                .ok()?,
            hash: bytes[16..48].try_into().ok()?,
        };
        (header.group != 0 && header.record != 0).then_some(header)
    }

    /// Stored bytes in one of this file's data rings.
    fn ring(&self) -> usize {
        (self.record + CHECK) * EXPANSION
    }

    /// How many records the payload makes, and how long the file is.
    fn layout(&self) -> Option<(usize, usize)> {
        let records = self.len.div_ceil(self.record);
        let groups = records.div_ceil(self.group);
        let body = records.checked_add(groups)?.checked_mul(self.ring())?;
        Some((records, body.checked_add(2 * HEADER_RING)?))
    }
}

/// The order a file's rings are stored in, as (group, place in the group): the
/// first ring of every group, then the second of every group, and so on. A
/// group's sum takes the place after its last record.
fn order(records: usize, group: usize) -> Vec<(usize, usize)> {
    let groups = records.div_ceil(group);
    let rings = |index: usize| group.min(records - index * group) + 1;
    (0..=group)
        .flat_map(|place| (0..groups).map(move |index| (index, place)))
        .filter(|(index, place)| *place < rings(*index))
        .collect()
}

/// What reading a file had to repair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Healed {
    /// Words with one flipped bit, corrected in place.
    pub corrected: usize,
    /// Points rebuilt from their relations inside a ring.
    pub rebuilt: usize,
    /// Rings rebuilt from the sum of their group.
    pub rings: usize,
    /// Sum rings and header copies that were lost while what they guard was
    /// not.
    pub spares: usize,
}

impl Healed {
    pub fn any(&self) -> bool {
        *self != Self::default()
    }

    pub fn add(&mut self, other: &Self) {
        self.corrected += other.corrected;
        self.rebuilt += other.rebuilt;
        self.rings += other.rings;
        self.spares += other.spares;
    }
}

impl fmt::Display for Healed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} bits corrected, {} points and {} rings rebuilt, {} spares lost",
            self.corrected, self.rebuilt, self.rings, self.spares
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileError {
    /// Too short to hold a header, or not the length its header describes.
    Length,
    /// Both copies of the header are beyond repair, or they disagree.
    Header,
    /// Two rings of group `0` are beyond repair.
    Lost(usize),
    /// Every ring read back, but the payload is not the one the header names.
    Checksum,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length => f.write_str("not the length its header describes"),
            Self::Header => f.write_str("both copies of the header are lost"),
            Self::Lost(group) => write!(f, "two rings of group {group} are lost"),
            Self::Checksum => f.write_str("the payload does not match its hash"),
        }
    }
}

/// Lays `payload` out as a holo file: records of `record` bytes, a sum ring
/// for every `group` of them.
pub fn encode(payload: &[u8], record: usize, group: usize) -> Vec<u8> {
    assert!(
        (1..=usize::from(u16::MAX)).contains(&record),
        "record size {record}"
    );
    assert!(
        (1..=usize::from(u8::MAX)).contains(&group),
        "group size {group}"
    );
    let header = Header {
        record,
        group,
        len: payload.len(),
        hash: *blake3::hash(payload).as_bytes(),
    };
    let (records, length) = header.layout().expect("encoded file length overflow");
    let mut stored = Vec::with_capacity(length);
    append_ring(&header.to_bytes(), &mut stored);
    let mut scratch = vec![0; record];
    for (index, place) in order(records, group) {
        let start = index * group * record;
        let chunk = &payload[start..][..(group * record).min(payload.len() - start)];
        if place == chunk.len().div_ceil(record) {
            scratch.fill(0);
            for bytes in chunk.chunks(record) {
                for (sum, byte) in scratch.iter_mut().zip(bytes) {
                    *sum ^= byte;
                }
            }
            append_ring(&scratch, &mut stored);
        } else {
            let tail = &chunk[place * record..];
            if tail.len() >= record {
                append_ring(&tail[..record], &mut stored);
            } else {
                scratch[..tail.len()].copy_from_slice(tail);
                scratch[tail.len()..].fill(0);
                append_ring(&scratch, &mut stored);
            }
        }
    }
    stored.extend_from_within(..HEADER_RING);
    stored
}

/// Reads a holo file back, repairing what its relations allow.
pub fn decode(stored: &[u8]) -> Result<(Vec<u8>, Healed), FileError> {
    if stored.len() < 2 * HEADER_RING {
        return Err(FileError::Length);
    }
    let mut points = e8::Repairs::default();
    let mut healed = Healed::default();
    let mut header = |at: usize| {
        unring(&stored[at..at + HEADER_RING], &mut points)
            .and_then(|bytes| Header::from_bytes(&bytes))
    };
    let header = match (header(0), header(stored.len() - HEADER_RING)) {
        (Some(first), Some(last)) if first == last => first,
        (Some(header), None) | (None, Some(header)) => {
            healed.spares += 1;
            header
        }
        _ => return Err(FileError::Header),
    };
    let (records, len) = header.layout().ok_or(FileError::Length)?;
    if stored.len() != len {
        return Err(FileError::Length);
    }

    // The sum ring of each group follows all its data rings. Scatter data directly
    // to its logical offset and keep only the missing position until the sum arrives.
    #[derive(Clone, Copy)]
    enum Missing {
        None,
        One(usize),
        Multiple,
    }
    let groups = records.div_ceil(header.group);
    let mut missing = vec![Missing::None; groups];
    let mut lost_group: Option<usize> = None;
    let mut payload = vec![0; records * header.record];
    let mut scratch = vec![0; header.record + CHECK];
    let body = stored[HEADER_RING..len - HEADER_RING].chunks_exact(header.ring());
    for ((index, place), ring) in order(records, header.group).into_iter().zip(body) {
        let group_start = index * header.group;
        let count = header.group.min(records - group_start);
        let readable = unring_into(ring, &mut scratch, &mut points);
        let data = &mut scratch[..header.record];
        if place < count {
            if readable {
                let start = (group_start + place) * header.record;
                payload[start..start + header.record].copy_from_slice(data);
            } else {
                missing[index] = match missing[index] {
                    Missing::None => Missing::One(place),
                    _ => Missing::Multiple,
                };
            }
            continue;
        }
        match (missing[index], readable) {
            (Missing::None, true) => {}
            (Missing::None, false) => healed.spares += 1,
            (Missing::One(place), true) => {
                let start = group_start * header.record;
                let group_data = &mut payload[start..start + count * header.record];
                // The missing record is still all zeroes.
                for sibling in group_data.chunks_exact(header.record) {
                    for (sum, byte) in data.iter_mut().zip(sibling) {
                        *sum ^= byte;
                    }
                }
                let offset = place * header.record;
                group_data[offset..offset + header.record].copy_from_slice(data);
                healed.rings += 1;
            }
            _ => lost_group = Some(lost_group.map_or(index, |old| old.min(index))),
        }
    }
    if let Some(index) = lost_group {
        return Err(FileError::Lost(index));
    }
    payload.truncate(header.len);
    if *blake3::hash(&payload).as_bytes() != header.hash {
        return Err(FileError::Checksum);
    }
    healed.corrected = points.corrected;
    healed.rebuilt = points.rebuilt;
    Ok((payload, healed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed pseudo-random stream.
    fn noise(seed: u64) -> impl FnMut() -> u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        }
    }

    fn payload(len: usize) -> Vec<u8> {
        let mut next = noise(len as u64 + 1);
        (0..len).map(|_| (next() >> 24) as u8).collect()
    }

    /// Where on the medium the ring at `place` of group `index` lies, in a
    /// file of `records` records of `record` bytes in groups of 16.
    fn ring_at(
        record: usize,
        records: usize,
        index: usize,
        place: usize,
    ) -> std::ops::Range<usize> {
        let nth = order(records, 16)
            .iter()
            .position(|at| *at == (index, place))
            .unwrap();
        let ring = (record + CHECK) * EXPANSION;
        let start = HEADER_RING + nth * ring;
        start..start + ring
    }

    #[test]
    fn the_checksum_is_standard_and_linear() {
        assert_eq!(crc16(b"123456789"), 0x31c3);
        let (a, b) = (payload(73), payload(74));
        let sum: Vec<u8> = a.iter().zip(&b).map(|(a, b)| a ^ b).collect();
        assert_eq!(crc16(&sum), crc16(&a) ^ crc16(&b[..73]));
    }

    #[test]
    fn a_sum_of_rings_is_a_ring() {
        let (a, b) = (payload(73), payload(173));
        let sum: Vec<u8> = a.iter().zip(&b).map(|(a, b)| a ^ b).collect();
        let (a, b, sum) = (ring(&a), ring(&b[..73]), ring(&sum));
        // The offsets of two rings cancel, so one is put back.
        assert!((0..sum.len()).all(|k| a[k] ^ b[k] ^ OFFSET == sum[k]));
    }

    #[test]
    fn neighbors_belong_to_different_groups() {
        // 40 records in groups of 16: two full groups and one of 8.
        let order = order(40, 16);
        assert_eq!(order.len(), 40 + 3);
        assert_eq!(order[..4], [(0, 0), (1, 0), (2, 0), (0, 1)]);
        // The short group's sum follows its last record; the others' come last.
        assert_eq!(order[24..27], [(0, 8), (1, 8), (2, 8)]);
        assert_eq!(order[27..29], [(0, 9), (1, 9)]);
        assert_eq!(order[41..], [(0, 16), (1, 16)]);
        assert!(order.windows(2).all(|pair| pair[0].0 != pair[1].0));
        assert!(super::order(0, 16).is_empty());
    }

    #[test]
    fn round_trip() {
        for (record, group) in [(1, 16), (64, 2), (64, 1), (73, 16)] {
            for len in [0, 1, 63, 64, 65, 73 * 16, 73 * 16 + 1, 5_000] {
                let payload = payload(len);
                let stored = encode(&payload, record, group);
                let records = len.div_ceil(record);
                let rings = records + records.div_ceil(group);
                assert_eq!(stored.len(), 2 * HEADER_RING + rings * (record + 2) * 4);
                assert_eq!(decode(&stored), Ok((payload, Healed::default())));
            }
        }
    }

    #[test]
    fn every_flipped_bit_is_corrected() {
        let payload = payload(200);
        let stored = encode(&payload, 20, 16);
        for bit in 0..stored.len() * 8 {
            let mut damaged = stored.clone();
            damaged[bit / 8] ^= 1 << (bit % 8);
            let healed = Healed {
                corrected: 1,
                ..Healed::default()
            };
            assert_eq!(decode(&damaged), Ok((payload.clone(), healed)), "bit {bit}");
        }
    }

    #[test]
    fn blank_media_is_never_data() {
        let payload = payload(73 * 40);
        let stored = encode(&payload, 73, 16);
        for blank in [0x00, 0xff] {
            assert_eq!(decode(&vec![blank; stored.len()]), Err(FileError::Header));
            // A blank stretch over any one ring is found and filled back in,
            // whether it held a record or a sum.
            for (index, place, rings, spares) in [
                (0, 5, 1, 0),
                (1, 0, 1, 0),
                (2, 7, 1, 0),
                (0, 16, 0, 1),
                (2, 8, 0, 1),
            ] {
                let mut damaged = stored.clone();
                damaged[ring_at(73, 40, index, place)].fill(blank);
                let (read, healed) = decode(&damaged).unwrap();
                assert_eq!(read, payload);
                assert_eq!((healed.rings, healed.spares), (rings, spares));
            }
            let mut damaged = stored.clone();
            damaged[..HEADER_RING].fill(blank);
            assert_eq!(decode(&damaged).unwrap().1.spares, 1);
        }
    }

    #[test]
    fn a_lost_ring_is_rebuilt_from_its_group() {
        // 50 records: three full groups and one of 2.
        let payload = payload(64 * 50);
        let stored = encode(&payload, 64, 16);
        let mut next = noise(7);
        let mut wreck = |stored: &mut [u8], index: usize, place: usize| {
            for byte in &mut stored[ring_at(64, 50, index, place)] {
                *byte = next() as u8;
            }
        };

        // One record gone from each group.
        let mut damaged = stored.clone();
        for (index, place) in [(0, 3), (1, 15), (2, 0), (3, 1)] {
            wreck(&mut damaged, index, place);
        }
        let (read, healed) = decode(&damaged).unwrap();
        assert_eq!(read, payload);
        assert_eq!(healed.rings, 4);

        // Two gone from one group is more than its sum can give back.
        wreck(&mut damaged, 1, 2);
        assert_eq!(decode(&damaged), Err(FileError::Lost(1)));
        // So is one record and the sum that would have rebuilt it.
        let mut damaged = stored.clone();
        wreck(&mut damaged, 2, 4);
        wreck(&mut damaged, 2, 16);
        assert_eq!(decode(&damaged), Err(FileError::Lost(2)));
    }

    #[test]
    fn a_hole_shorter_than_a_stripe_is_filled() {
        // 200 records in groups of 16: twelve full groups, so a hole that
        // touches twelve rings takes one from each group at most.
        let payload = payload(73 * 200);
        let stored = encode(&payload, 73, 16);
        let ring = (73 + CHECK) * EXPANSION;
        for start in (0..stored.len() - 11 * ring).step_by(997) {
            let mut damaged = stored.clone();
            damaged[start..start + 11 * ring].fill(0);
            let (read, healed) = decode(&damaged).unwrap();
            assert_eq!(read, payload, "hole at {start}");
            assert!((10..=12).contains(&(healed.rings + healed.spares)));
        }

        // The root record's layout, groups of 2: any lost 4 KiB block is
        // filled, wherever it falls.
        let root = super::tests::payload(4_144);
        let stored = encode(&root, 64, 2);
        for start in (0..stored.len() - 4_096).step_by(61) {
            let mut damaged = stored.clone();
            damaged[start..start + 4_096].fill(0xff);
            assert_eq!(decode(&damaged).unwrap().0, root, "hole at {start}");
        }
    }

    #[test]
    fn bursts_never_read_back_wrong() {
        let payload = payload(73 * 100);
        let stored = encode(&payload, 73, 16);
        let mut next = noise(11);
        for _ in 0..2_000 {
            let len = 1 + next() as usize % 48;
            let start = next() as usize % (stored.len() - len);
            let mut damaged = stored.clone();
            for byte in &mut damaged[start..start + len] {
                *byte = next() as u8;
            }
            let read = decode(&damaged);
            assert_eq!(
                read.map(|(read, _)| read),
                Ok(payload.clone()),
                "{len} at {start}"
            );
        }
    }

    #[test]
    fn the_header_is_at_both_ends() {
        let payload = payload(1_000);
        let stored = encode(&payload, 64, 16);
        let spare = Healed {
            spares: 1,
            ..Healed::default()
        };
        let mut damaged = stored.clone();
        damaged[..HEADER_RING].fill(0x5a);
        assert_eq!(decode(&damaged), Ok((payload.clone(), spare)));
        let mut damaged = stored.clone();
        let end = stored.len() - HEADER_RING;
        damaged[end..].fill(0x5a);
        assert_eq!(decode(&damaged), Ok((payload.clone(), spare)));
        damaged[..HEADER_RING].fill(0x5a);
        assert_eq!(decode(&damaged), Err(FileError::Header));

        assert_eq!(decode(&stored[..stored.len() - 1]), Err(FileError::Length));
        let mut longer = stored.clone();
        longer.push(0);
        assert_eq!(decode(&longer), Err(FileError::Length));
        assert_eq!(decode(&stored[..100]), Err(FileError::Length));
    }

    #[test]
    fn a_swapped_payload_is_refused() {
        let ours = encode(&payload(1_000), 64, 16);
        let theirs = encode(&vec![7; 1_000], 64, 16);
        let end = ours.len() - HEADER_RING;
        let mut spliced = theirs.clone();
        spliced[..HEADER_RING].copy_from_slice(&ours[..HEADER_RING]);
        spliced[end..].copy_from_slice(&ours[end..]);
        assert_eq!(decode(&spliced), Err(FileError::Checksum));
    }
}
