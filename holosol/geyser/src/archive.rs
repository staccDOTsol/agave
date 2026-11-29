//! The byte stream is split into independent E8 files so startup-size archives
//! can be produced and read with one page plus one account in working memory.
pub use holosol::file::pack::PackCodec;
use {
    holosol::{
        file::{
            self,
            pack::{PAGE, encode_page, read_page},
        },
        site::Site,
    },
    std::{
        fs::{self, File},
        io::{self, BufReader, Cursor, Read, Write},
        path::{Path, PathBuf},
    },
    tempfile::NamedTempFile,
};

pub mod delta;

const MAX_ACCOUNT: usize = 10 * 1024 * 1024;
const MAX_WIRE: usize = 64 * 1024;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[derive(Debug, Clone)]
pub struct Pack {
    pub hash: Site,
    pub bytes: u64,
}

impl Pack {
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("data-{}.hpack", self.hash))
    }
}

#[derive(Debug)]
pub struct PackWriter {
    temp: NamedTempFile,
    codec: PackCodec,
    page: Vec<u8>,
    hash: blake3::Hasher,
    bytes: u64,
    #[cfg(target_os = "linux")]
    snapshot_encoded_bytes: Option<u64>,
}

impl PackWriter {
    pub fn new(dir: &Path) -> io::Result<Self> {
        Self::with_codec(dir, PackCodec::default())
    }

    pub fn with_codec(dir: &Path, codec: PackCodec) -> io::Result<Self> {
        Ok(Self {
            temp: NamedTempFile::new_in(dir)?,
            codec,
            page: Vec::with_capacity(PAGE),
            hash: blake3::Hasher::new(),
            bytes: 0,
            #[cfg(target_os = "linux")]
            snapshot_encoded_bytes: None,
        })
    }

    /// Create the writer used by the startup account stream. On Linux, a
    /// caller can release completed ranges of this private file from cache.
    pub fn for_snapshot(
        dir: &Path,
        codec: PackCodec,
        release_write_cache: bool,
    ) -> io::Result<Self> {
        #[cfg(not(target_os = "linux"))]
        if release_write_cache {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "release_snapshot_write_cache requires Linux",
            ));
        }
        let writer = Self::with_codec(dir, codec)?;
        #[cfg(target_os = "linux")]
        let writer = Self {
            snapshot_encoded_bytes: release_write_cache.then_some(0),
            ..writer
        };
        Ok(writer)
    }

    pub fn finish(mut self, dir: &Path) -> io::Result<Pack> {
        self.flush_page()?;
        let pack = Pack {
            hash: Site(*self.hash.finalize().as_bytes()),
            bytes: self.bytes,
        };
        self.temp.as_file().sync_all()?;
        #[cfg(target_os = "linux")]
        if self.snapshot_encoded_bytes.is_some() {
            // The final sync covers the partial batch and file metadata.
            Self::advise_release(self.temp.as_file(), 0, None);
        }
        if let Err(err) = self.temp.persist_noclobber(pack.path(dir)) {
            if err.error.kind() != io::ErrorKind::AlreadyExists {
                return Err(err.error);
            }
            PackReader::open(dir, &pack)?.verify()?;
        }
        File::open(dir)?.sync_all()?;
        Ok(pack)
    }

    fn flush_page(&mut self) -> io::Result<()> {
        if !self.page.is_empty() {
            let encoded = encode_page(&self.page, self.codec)?;
            self.temp.write_all(&encoded)?;
            #[cfg(target_os = "linux")]
            if let Some(written) = self.snapshot_encoded_bytes {
                const BATCH: u64 = 256 * 1024 * 1024;
                let end = written + encoded.len() as u64;
                let start = written / BATCH * BATCH;
                let complete = end / BATCH * BATCH;
                self.snapshot_encoded_bytes = Some(end);
                if let Some(len) = std::num::NonZeroU64::new(complete - start) {
                    self.temp.as_file().sync_data()?;
                    if !Self::advise_release(self.temp.as_file(), start, Some(len)) {
                        self.snapshot_encoded_bytes = None;
                    }
                }
            }
            self.hash.update(&self.page);
            self.page.clear();
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn advise_release(file: &File, offset: u64, len: Option<std::num::NonZeroU64>) -> bool {
        // Cache advice is optional. A real write or sync error still aborts the pack.
        if let Err(error) = rustix::fs::fadvise(file, offset, len, rustix::fs::Advice::DontNeed) {
            eprintln!("Holosol could not release snapshot write cache at {offset}: {error}");
            return false;
        }
        true
    }
}

impl Write for PackWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.page.len() == PAGE {
            self.flush_page()?;
        }
        let n = bytes.len().min(PAGE - self.page.len());
        self.page.extend_from_slice(&bytes[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.temp.flush()
    }
}

pub struct PackReader {
    file: BufReader<File>,
    page: Cursor<Vec<u8>>,
    hash: blake3::Hasher,
    expected: Site,
    remaining: u64,
    pub healed: file::Healed,
}

impl PackReader {
    pub fn open(dir: &Path, pack: &Pack) -> io::Result<Self> {
        Ok(Self {
            file: BufReader::new(File::open(pack.path(dir))?),
            page: Cursor::default(),
            hash: blake3::Hasher::new(),
            expected: pack.hash,
            remaining: pack.bytes,
            healed: file::Healed::default(),
        })
    }

    pub fn verify(mut self) -> io::Result<file::Healed> {
        io::copy(&mut self, &mut io::sink())?;
        Ok(self.healed)
    }
}

impl Read for PackReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let n = self.page.read(output)?;
        if n != 0 {
            return Ok(n);
        }
        if self.remaining == 0 {
            if self.hash.finalize().as_bytes() != &self.expected.0 || self.file.read(&mut [0])? != 0
            {
                return Err(invalid("archive stream length or BLAKE3 mismatch"));
            }
            return Ok(0);
        }
        let raw_len = self.remaining.min(PAGE as u64) as usize;
        let (raw, repairs) = read_page(&mut self.file, raw_len)?;
        self.healed.add(&repairs);
        self.hash.update(&raw);
        self.remaining -= raw_len as u64;
        self.page = Cursor::new(raw);
        self.page.read(output)
    }
}

/// Write directly from Geyser's borrowed account data without making a copy.
#[derive(Debug)]
pub(crate) struct Account<'a> {
    pub key: Site,
    pub owner: Site,
    pub balance: u64,
    pub executable: bool,
    pub rent_epoch: u64,
    pub version: u64,
    pub data: &'a [u8],
}

impl Account<'_> {
    pub fn header(&self, slot: u64, version: u64) -> io::Result<[u8; 106]> {
        if self.data.len() > MAX_ACCOUNT {
            return Err(invalid("account exceeds maximum data length"));
        }
        let mut header = [0; 106];
        let mut out = &mut header[..];
        out.write_all(&[1])?;
        out.write_all(&slot.to_le_bytes())?;
        out.write_all(&version.to_le_bytes())?;
        out.write_all(&self.key.0)?;
        out.write_all(&self.owner.0)?;
        out.write_all(&self.balance.to_le_bytes())?;
        out.write_all(&[self.executable as u8])?;
        out.write_all(&self.rent_epoch.to_le_bytes())?;
        out.write_all(&(self.data.len() as u64).to_le_bytes())?;
        Ok(header)
    }
}

pub(crate) fn transaction_header(index: usize, len: usize) -> io::Result<[u8; 17]> {
    if len > MAX_WIRE {
        return Err(invalid("transaction exceeds maximum wire size"));
    }
    let mut header = [2; 17];
    header[1..9].copy_from_slice(&(index as u64).to_le_bytes());
    header[9..].copy_from_slice(&(len as u64).to_le_bytes());
    Ok(header)
}

#[derive(Debug, PartialEq)]
pub enum Record {
    Account {
        slot: u64,
        version: u64,
        key: Site,
        owner: Site,
        balance: u64,
        executable: bool,
        rent_epoch: u64,
        data: Vec<u8>,
    },
    Transaction {
        index: u64,
        wire: Vec<u8>,
    },
}

fn array<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut v = [0; N];
    reader.read_exact(&mut v)?;
    Ok(v)
}

fn number(reader: &mut impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(array(reader)?))
}

fn blob(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let len = number(reader)?;
    if len > limit as u64 {
        return Err(invalid("oversized archive record"));
    }
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn next_record(reader: &mut impl Read) -> io::Result<Option<Record>> {
    let mut tag = [0];
    if reader.read(&mut tag)? == 0 {
        return Ok(None);
    }
    match tag[0] {
        1 => {
            let slot = number(reader)?;
            let version = number(reader)?;
            let key = Site(array(reader)?);
            let owner = Site(array(reader)?);
            let balance = number(reader)?;
            let executable = match array::<1>(reader)? {
                [0] => false,
                [1] => true,
                _ => return Err(invalid("invalid executable flag")),
            };
            let rent_epoch = number(reader)?;
            let data = blob(reader, MAX_ACCOUNT)?;
            Ok(Some(Record::Account {
                slot,
                version,
                key,
                owner,
                balance,
                executable,
                rent_epoch,
                data,
            }))
        }
        2 => Ok(Some(Record::Transaction {
            index: number(reader)?,
            wire: blob(reader, MAX_WIRE)?,
        })),
        _ => Err(invalid("unknown archive record")),
    }
}

pub fn manifest(path: &Path) -> io::Result<(serde_json::Value, file::Healed)> {
    let (raw, healed) = file::decode(&fs::read(path)?).map_err(|err| invalid(err.to_string()))?;
    Ok((serde_json::from_slice(&raw)?, healed))
}

pub fn pack_from_manifest(value: &serde_json::Value) -> io::Result<Pack> {
    let hash = value["pack_hash"]
        .as_str()
        .ok_or_else(|| invalid("missing archive hash"))?
        .parse::<Site>()
        .map_err(invalid)?;
    let bytes = value["pack_bytes"]
        .as_u64()
        .ok_or_else(|| invalid("missing archive length"))?;
    Ok(Pack { hash, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_share_logical_identity_and_verify_existing_packs() {
        let data = vec![6; PAGE * 2 + 19];
        let mut sizes = Vec::new();
        for (first, second) in [
            (PackCodec::E8, PackCodec::E8Lz4),
            (PackCodec::E8Lz4, PackCodec::E8),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let persist = |codec| {
                let mut writer = PackWriter::with_codec(dir.path(), codec).unwrap();
                writer.write_all(&data).unwrap();
                writer.finish(dir.path())
            };
            let pack = persist(first).unwrap();
            let path = pack.path(dir.path());
            let original = fs::read(&path).unwrap();
            assert_eq!(persist(second).unwrap().hash, pack.hash);
            assert_eq!(pack.hash.0, *blake3::hash(&data).as_bytes());
            assert_eq!(original, fs::read(&path).unwrap());
            sizes.push(original.len());
            let mut reader = PackReader::open(dir.path(), &pack).unwrap();
            let mut recovered = Vec::new();
            reader.read_to_end(&mut recovered).unwrap();
            assert_eq!(data, recovered);
            fs::write(&path, [0; 5]).unwrap();
            assert!(persist(second).is_err());
        }
        assert!(sizes[1] < sizes[0]);
    }

    #[test]
    fn pack_hash_matches_stream_across_fragmented_writes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let bytes: Vec<_> = (0..PAGE * 2 + 1).map(|i| (i % 251) as u8).collect();
        for len in [0, 1, PAGE - 1, PAGE, PAGE + 1, bytes.len()] {
            let data = &bytes[..len];
            let mut writer = PackWriter::with_codec(dir.path(), PackCodec::E8Lz4)?;
            for piece in data.chunks(106) {
                writer.write_all(piece)?;
                writer.flush()?;
            }
            let pack = writer.finish(dir.path())?;
            assert_eq!(pack.bytes, len as u64);
            assert_eq!(pack.hash.0, *blake3::hash(data).as_bytes());
            let expected = data
                .chunks(PAGE)
                .map(|page| encode_page(page, PackCodec::E8Lz4))
                .collect::<io::Result<Vec<_>>>()?
                .concat();
            assert_eq!(fs::read(pack.path(dir.path()))?, expected);
        }
        Ok(())
    }

    #[test]
    fn multiple_e8_pages_recover_data_and_detect_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<_> = (0..PAGE * 2 + 123).map(|i| (i % 241) as u8).collect();
        let mut writer = PackWriter::new(dir.path()).unwrap();
        writer.write_all(&data).unwrap();
        let pack = writer.finish(dir.path()).unwrap();
        let path = pack.path(dir.path());
        let mut physical = fs::read(&path).unwrap();
        physical[1024] ^= 1;
        fs::write(&path, &physical).unwrap();
        let mut reader = PackReader::open(dir.path(), &pack).unwrap();
        let mut recovered = Vec::new();
        reader.read_to_end(&mut recovered).unwrap();
        assert_eq!(recovered, data);
        assert!(reader.healed.any());
        fs::write(&path, &physical[..physical.len() - 1]).unwrap();
        assert!(
            PackReader::open(dir.path(), &pack)
                .unwrap()
                .verify()
                .is_err()
        );
    }
}

#[cfg(test)]
mod benchmark;
