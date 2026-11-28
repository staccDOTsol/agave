//! Independently framed archive pages. Both representations are native E8 files.
use {
    super::{decode, encode, unring, Header, Healed, CHECK, EXPANSION, HEADER_RING},
    crate::e8::Repairs,
    std::{
        io::{self, Read},
        str::FromStr,
    },
};

pub const PAGE: usize = 16 * 1024;
const RECORD: usize = 256;
const GROUP: usize = 16;
const MAGIC: &[u8; 8] = b"HPKLZ4\0\x01";
const DIGEST_START: usize = MAGIC.len() + 2;
const DATA_START: usize = DIGEST_START + 32;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PackCodec {
    #[default]
    E8,
    E8Lz4,
}

impl FromStr for PackCodec {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "e8" => Ok(Self::E8),
            "e8-lz4" => Ok(Self::E8Lz4),
            _ => Err("archive codec must be e8 or e8-lz4"),
        }
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Encode an archive page, retaining the legacy representation unless at least
/// one entire data ring can be saved. Each compressed block has its own dictionary.
pub fn encode_page(raw: &[u8], codec: PackCodec) -> io::Result<Vec<u8>> {
    if raw.is_empty() || raw.len() > PAGE {
        return Err(invalid("archive page length out of range"));
    }
    if codec == PackCodec::E8Lz4 && raw.len() > RECORD {
        let mut envelope = vec![0; DATA_START + lz4::block::compress_bound(raw.len())?];
        let used = lz4::block::compress_to_buffer(raw, None, false, &mut envelope[DATA_START..])?;
        envelope.truncate(DATA_START + used);
        if envelope.len().div_ceil(RECORD) < raw.len().div_ceil(RECORD) {
            envelope[..MAGIC.len()].copy_from_slice(MAGIC);
            envelope[MAGIC.len()..DIGEST_START].copy_from_slice(&(raw.len() as u16).to_le_bytes());
            envelope[DIGEST_START..DATA_START].copy_from_slice(blake3::hash(raw).as_bytes());
            return Ok(encode(&envelope, RECORD, GROUP));
        }
    }
    Ok(encode(raw, RECORD, GROUP))
}

fn physical_len(records: usize) -> usize {
    2 * HEADER_RING + (records + records.div_ceil(GROUP)) * (RECORD + CHECK) * EXPANSION
}

/// Only a corrected, CRC-checked header of the expected geometry can size a read.
fn frame_len(ring: &[u8], logical_len: usize) -> Option<usize> {
    let header = Header::from_bytes(&unring(ring, &mut Repairs::default())?)?;
    (header.record == RECORD && header.group == GROUP && (1..=logical_len).contains(&header.len))
        .then(|| physical_len(header.len.div_ceil(RECORD)))
}

fn logical_page(physical: &[u8], logical_len: usize) -> io::Result<(Vec<u8>, Healed)> {
    let (payload, healed) = decode(physical).map_err(|e| invalid(e.to_string()))?;
    if payload.len() == logical_len {
        return Ok((payload, healed));
    }
    if payload.len().div_ceil(RECORD) >= logical_len.div_ceil(RECORD)
        || payload.len() <= DATA_START
        || !payload.starts_with(MAGIC)
        || payload[MAGIC.len()..DIGEST_START] != (logical_len as u16).to_le_bytes()
    {
        return Err(invalid("invalid compact archive page header"));
    }
    let raw = lz4::block::decompress(&payload[DATA_START..], Some(logical_len as i32))?;
    if raw.len() != logical_len
        || blake3::hash(&raw).as_bytes() != &payload[DIGEST_START..DATA_START]
    {
        return Err(invalid("compact archive page length or BLAKE3 mismatch"));
    }
    Ok((raw, healed))
}

/// Read exactly one page using the logical length from the pack manifest.
/// With a lost front header, try each legal trailing-header position up to the
/// uncompressed page's extent. A candidate must verify its entire E8 payload.
pub fn read_page(reader: &mut impl Read, logical_len: usize) -> io::Result<(Vec<u8>, Healed)> {
    if !(1..=PAGE).contains(&logical_len) {
        return Err(invalid("archive page length out of range"));
    }
    let mut first = [0; HEADER_RING];
    reader.read_exact(&mut first)?;
    if let Some(length) = frame_len(&first, logical_len) {
        let mut frame = vec![0; length];
        frame[..HEADER_RING].copy_from_slice(&first);
        reader.read_exact(&mut frame[HEADER_RING..])?;
        return logical_page(&frame, logical_len);
    }

    let mut frame = first.to_vec();
    for count in 1..=logical_len.div_ceil(RECORD) {
        let previous = frame.len();
        let length = physical_len(count);
        frame.resize(length, 0);
        reader.read_exact(&mut frame[previous..])?;
        if frame_len(&frame[length - HEADER_RING..], logical_len) == Some(length) {
            if let Ok(page) = logical_page(&frame, logical_len) {
                return Ok(page);
            }
        }
    }
    Err(invalid("cannot locate a valid E8 archive page header"))
}

#[cfg(test)]
mod tests {
    use {super::*, std::io::Cursor};

    fn assert_page(frame: &[u8], raw: &[u8]) -> Healed {
        let mut input = Cursor::new(frame);
        let (recovered, healed) = read_page(&mut input, raw.len()).unwrap();
        assert_eq!(recovered, raw);
        assert_eq!(input.position(), frame.len() as u64);
        healed
    }

    #[test]
    fn adaptive_pages_preserve_legacy_bytes_and_decode_in_isolation() {
        let mut random = vec![0; PAGE];
        blake3::Hasher::new().finalize_xof().fill(&mut random);
        // A legitimate raw page can start with the same bytes as the envelope.
        random[..MAGIC.len()].copy_from_slice(MAGIC);
        let mut stream = Vec::new();
        let mut offsets = Vec::new();
        for raw in [
            &vec![0; PAGE],
            &random,
            &vec![9; RECORD],
            &vec![5; RECORD + 1],
        ] {
            offsets.push((stream.len(), raw.clone()));
            let frame = encode_page(raw, PackCodec::E8Lz4).unwrap();
            let legacy = encode_page(raw, PackCodec::E8).unwrap();
            assert_eq!(legacy, encode(raw, RECORD, GROUP));
            if raw == &random || raw.len() == RECORD {
                assert_eq!(frame, legacy);
            } else {
                assert!(frame.len() < legacy.len());
            }
            assert_eq!(assert_page(&frame, raw), Healed::default());
            stream.extend(frame);
        }
        for (offset, raw) in offsets.into_iter().rev() {
            let (recovered, _) = read_page(&mut &stream[offset..], raw.len()).unwrap();
            assert_eq!(recovered, raw);
        }
    }

    #[test]
    fn erasures_on_both_representations_leave_the_next_page_aligned() {
        let raw = vec![42; PAGE];
        let next = encode_page(&[13; 700], PackCodec::E8Lz4).unwrap();
        for codec in [PackCodec::E8, PackCodec::E8Lz4] {
            let good = encode_page(&raw, codec).unwrap();
            let mut damaged = good.clone();
            let end = damaged.len();
            damaged[end - HEADER_RING..].fill(0);
            damaged[HEADER_RING + 4] ^= 1;
            let healed = assert_page(&damaged, &raw);
            assert_eq!((healed.corrected, healed.spares), (1, 1));

            damaged.copy_from_slice(&good);
            damaged[..HEADER_RING + (RECORD + CHECK) * EXPANSION].fill(0);
            damaged.extend_from_slice(&next);
            let mut cursor = Cursor::new(damaged);
            let (recovered, healed) = read_page(&mut cursor, raw.len()).unwrap();
            assert_eq!(recovered, raw);
            assert_eq!((healed.rings, healed.spares), (1, 1));
            assert_eq!(cursor.position(), end as u64);
            assert_eq!(read_page(&mut cursor, 700).unwrap().0, vec![13; 700]);
        }
    }

    #[test]
    fn malformed_compact_pages_fail_even_inside_authentic_e8_files() {
        let frame = encode_page(&vec![17; PAGE], PackCodec::E8Lz4).unwrap();
        let (envelope, _) = decode(&frame).unwrap();
        for bad in [
            {
                let mut bytes = envelope.clone();
                bytes[0] ^= 1;
                bytes
            },
            {
                let mut bytes = envelope.clone();
                bytes[MAGIC.len()..DIGEST_START].fill(0xff);
                bytes
            },
            {
                let mut bytes = envelope.clone();
                bytes[DIGEST_START] ^= 1;
                bytes
            },
            {
                let mut bytes = envelope.clone();
                bytes.truncate(DATA_START + 1);
                bytes
            },
            {
                let mut bytes = envelope.clone();
                bytes.extend([0xff; 4]);
                bytes
            },
        ] {
            let wrapped = encode(&bad, RECORD, GROUP);
            assert!(read_page(&mut wrapped.as_slice(), PAGE).is_err());
        }
        let mut missing_headers = frame.clone();
        missing_headers[..HEADER_RING].fill(0);
        let end = missing_headers.len();
        missing_headers[end - HEADER_RING..].fill(0);
        assert!(read_page(&mut missing_headers.as_slice(), PAGE).is_err());
        assert!(read_page(&mut &frame[..frame.len() - 1], PAGE).is_err());
        assert!(read_page(&mut frame.as_slice(), PAGE + 1).is_err());
        assert!(read_page(&mut frame.as_slice(), 0).is_err());
        // A body that legitimately expands past the caller's bound fails within LZ4.
        assert!(lz4::block::decompress(&envelope[DATA_START..], Some(1)).is_err());
    }
}
