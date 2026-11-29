//! An unlinked, process-private row file for one compact index bin.
use {
    memmap2::{MmapMut, MmapOptions},
    solana_pubkey::Pubkey,
    std::{fs::File, io, path::PathBuf, sync::Arc},
};

const ROW_BYTES: usize = 48;
const FIRST_MAPPING: usize = 4096;
const MAX_GROWTH: usize = 4 << 20;

pub(super) struct FileRows<V> {
    directory: Arc<PathBuf>,
    // Release the mapping before the private file.
    map: Option<MmapMut>,
    file: Option<File>,
    encode: fn(V) -> [u8; 16],
    decode: fn([u8; 16]) -> V,
    len: usize,
}

impl<V: Copy> FileRows<V> {
    pub(super) fn new(
        directory: Arc<PathBuf>,
        encode: fn(V) -> [u8; 16],
        decode: fn([u8; 16]) -> V,
    ) -> Self {
        Self {
            directory,
            map: None,
            file: None,
            encode,
            decode,
            len: 0,
        }
    }

    #[cfg(unix)]
    fn ensure_unlinked(file: &File) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        // Some filesystems create a mode-0600 file and then unlink it. Verify
        // that fallback actually removed its name before granting a writable map.
        if file.metadata()?.nlink() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "compact index row file still has a directory entry",
            ));
        }
        Ok(())
    }

    fn resize(&mut self, bytes: usize) -> io::Result<()> {
        if self.file.is_none() {
            let file = tempfile::tempfile_in(self.directory.as_ref())?;
            #[cfg(unix)]
            Self::ensure_unlinked(&file)?;
            self.file = Some(file);
        }
        let file = self.file.as_ref().unwrap();
        let old = self.map.as_ref().map_or(0, |map| map.len());
        let end = i64::try_from(bytes).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "row file exceeds the maximum file offset",
            )
        })?;
        if bytes > old {
            // Reserve the actual blocks first. A full index device must surface
            // an error here rather than delivering SIGBUS on a later row access.
            #[cfg(target_os = "linux")]
            nix::fcntl::posix_fallocate(file, old as i64, end - old as i64)?;
            #[cfg(not(target_os = "linux"))]
            {
                use std::io::{Seek, SeekFrom, Write};
                let mut writer = file;
                writer.seek(SeekFrom::Start(old as u64))?;
                io::copy(
                    &mut std::io::Read::take(io::repeat(0), (bytes - old) as u64),
                    &mut writer,
                )?;
                writer.flush()?;
                file.sync_data()?;
            }
        }
        let replacement = Self::map(file, bytes)?;
        if bytes < old {
            file.set_len(end as u64)?;
        }
        self.map = Some(replacement);
        Ok(())
    }

    fn map(file: &File, bytes: usize) -> io::Result<MmapMut> {
        // SAFETY: this object owns the anonymous file's only handle. During
        // replacement both maps can exist, but the exclusive bin lock keeps
        // all row accesses out of resize. No slices escape to index callers.
        // The old map is never accessed after a successful truncation.
        let map = unsafe { MmapOptions::new().len(bytes).map_mut(file) }?;
        #[cfg(unix)]
        map.advise(memmap2::Advice::Random)?;
        Ok(map)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn drop_cached_pages(&mut self) -> io::Result<()> {
        let Some(map) = self.map.take() else {
            return Ok(());
        };
        let len = map.len();
        map.flush()?;
        drop(map);
        let file = self.file.as_ref().unwrap();
        nix::fcntl::posix_fadvise(
            file,
            0,
            0,
            nix::fcntl::PosixFadviseAdvice::POSIX_FADV_DONTNEED,
        )?;
        self.map = Some(Self::map(file, len)?);
        Ok(())
    }

    fn bytes(&self, i: usize) -> &[u8] {
        assert!(i < self.len);
        let start = i * ROW_BYTES;
        &self.map.as_ref().unwrap()[start..start + ROW_BYTES]
    }

    pub(super) fn key(&self, i: usize) -> Pubkey {
        Pubkey::new_from_array(self.bytes(i)[..32].try_into().unwrap())
    }

    pub(super) fn value(&self, i: usize) -> V {
        (self.decode)(self.bytes(i)[32..].try_into().unwrap())
    }

    pub(super) fn write(&mut self, i: usize, row: (Pubkey, V)) {
        assert!(i < self.len);
        let start = i * ROW_BYTES;
        let bytes = &mut self.map.as_mut().unwrap()[start..start + ROW_BYTES];
        bytes[..32].copy_from_slice(row.0.as_ref());
        bytes[32..].copy_from_slice(&(self.encode)(row.1));
    }

    pub(super) fn push(&mut self, row: (Pubkey, V)) {
        let len = self.len.checked_add(1).unwrap();
        let needed = len.checked_mul(ROW_BYTES).unwrap();
        let old = self.map.as_ref().map_or(0, |m| m.len());
        if needed > old {
            let growth = old.clamp(FIRST_MAPPING, MAX_GROWTH);
            let bytes = old.checked_add(growth).unwrap().max(needed);
            self.resize(bytes).unwrap_or_else(|error| {
                panic!(
                    "could not reserve {bytes} bytes for compact index rows in {}: {error}",
                    self.directory.display()
                )
            });
        }
        self.len = len;
        self.write(len - 1, row);
    }

    pub(super) fn pop(&mut self) -> (Pubkey, V) {
        let i = self.len - 1;
        let row = (self.key(i), self.value(i));
        self.len = i;
        if i == 0 {
            self.map = None;
            self.file = None;
        } else {
            let used = i * ROW_BYTES;
            let capacity = self.map.as_ref().unwrap().len();
            if i.is_multiple_of(64) && capacity > FIRST_MAPPING && used < capacity / 4 {
                let bytes = (used * 2).next_multiple_of(FIRST_MAPPING);
                // Trimming is optional. Keep the valid, larger old mapping if
                // the OS cannot allocate a replacement or truncate the file.
                let _ = self.resize(bytes);
            }
        }
        row
    }

    #[cfg(all(test, unix))]
    pub(super) fn disk_bytes(&self) -> u64 {
        use std::os::unix::fs::MetadataExt;
        self.file
            .as_ref()
            .map_or(0, |f| f.metadata().unwrap().blocks() * 512)
    }

    #[cfg(test)]
    pub(super) fn mapped_bytes(&self) -> usize {
        self.map.as_ref().map_or(0, |m| m.len())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn named_descriptors_are_rejected_before_mapping() {
        let directory = tempfile::tempdir().unwrap();
        let named = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        let error = FileRows::<[u8; 16]>::ensure_unlinked(named.as_file()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let anonymous = tempfile::tempfile_in(directory.path()).unwrap();
        FileRows::<[u8; 16]>::ensure_unlinked(&anonymous).unwrap();
    }

    #[test]
    #[ignore = "requires a private one-MiB scratch mount supplied by HOLOSOL_INDEX_ENOSPC_DIR"]
    fn full_file_device_preserves_existing_rows() {
        let directory = std::env::var_os("HOLOSOL_INDEX_ENOSPC_DIR").unwrap();
        let mut rows = FileRows::new(Arc::new(directory.into()), |v| v, |v| v);
        let key = Pubkey::new_unique();
        let value = [72; 16];
        rows.push((key, value));
        let allocated = rows.mapped_bytes();
        let error = rows.resize(2 << 20).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(nix::libc::ENOSPC));
        assert_eq!(rows.mapped_bytes(), allocated);
        assert_eq!(rows.key(0), key);
        assert_eq!(rows.value(0), value);
        assert_eq!(rows.pop(), (key, value));
        assert_eq!(rows.mapped_bytes(), 0);
    }
}
