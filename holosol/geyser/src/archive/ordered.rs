//! Startup-only workers encode bounded batches. The producer writes results in submission order.
use {
    super::{PAGE, Pack, PackCodec, PackWriter, encode_page, publish_pack},
    std::{
        collections::VecDeque,
        io::{self, Write},
        path::Path,
        sync::mpsc::{self, Receiver, SyncSender},
        thread::{self, JoinHandle},
    },
    tempfile::NamedTempFile,
};

const BATCH_BYTES: usize = 16 * PAGE;
const THREADS: usize = 2;

#[derive(Debug)]
struct Buffers {
    raw: Vec<u8>,
    encoded: Vec<u8>,
}

impl Buffers {
    fn new() -> Self {
        Self {
            raw: Vec::with_capacity(BATCH_BYTES),
            encoded: Vec::new(),
        }
    }

    fn encode(mut self, codec: PackCodec) -> io::Result<Self> {
        self.encoded.clear();
        for page in self.raw.chunks(PAGE) {
            self.encoded.extend_from_slice(&encode_page(page, codec)?);
        }
        self.raw.clear();
        Ok(self)
    }
}

type Reply = io::Result<Buffers>;
struct Batch {
    buffers: Buffers,
    response: SyncSender<Reply>,
}

#[derive(Debug, Default)]
struct OrderedPages {
    senders: Vec<SyncSender<Batch>>,
    workers: Vec<JoinHandle<()>>,
    pending: VecDeque<Receiver<Reply>>,
    next: usize,
}

impl OrderedPages {
    fn new(codec: PackCodec) -> io::Result<Self> {
        let mut pool = Self::default();
        for i in 0..THREADS {
            let (send, receive) = mpsc::sync_channel::<Batch>(1);
            let worker = thread::Builder::new()
                .name(format!("holoStartup{i}"))
                .spawn(move || {
                    for batch in receive {
                        let encoded = batch.buffers.encode(codec);
                        if batch.response.send(encoded).is_err() {
                            break;
                        }
                    }
                })?;
            pool.senders.push(send);
            pool.workers.push(worker);
        }
        Ok(pool)
    }

    fn submit(&mut self, raw: &mut Vec<u8>, output: &mut impl Write) -> io::Result<()> {
        let mut buffers = if self.pending.len() == self.senders.len() * 2 {
            self.write_next(output)?
        } else {
            Buffers::new()
        };
        std::mem::swap(&mut buffers.raw, raw);
        let (response, result) = mpsc::sync_channel(1);
        self.senders[self.next]
            .send(Batch { buffers, response })
            .map_err(|_| io::Error::other("startup encoder stopped"))?;
        self.next = (self.next + 1) % self.senders.len();
        self.pending.push_back(result);
        Ok(())
    }

    fn write_next(&mut self, output: &mut impl Write) -> io::Result<Buffers> {
        let result = self.pending.pop_front().expect("queued batch");
        let bytes = result
            .recv()
            .map_err(|_| io::Error::other("startup encoder lost its result"))??;
        output.write_all(&bytes.encoded)?;
        Ok(bytes)
    }

    fn drain(&mut self, output: &mut impl Write) -> io::Result<()> {
        while !self.pending.is_empty() {
            self.write_next(output)?;
        }
        Ok(())
    }
}

impl Drop for OrderedPages {
    fn drop(&mut self) {
        self.pending.clear();
        self.senders.clear();
        for worker in self.workers.drain(..) {
            // A worker panic already disconnects the pending response and prevents publication.
            let _ = worker.join();
        }
    }
}

/// Normal rooted packs always use PackWriter. Snapshot capture can opt in to two
/// encoders. Only the producer writes the file and updates the manifest stream hash.
#[derive(Debug)]
pub(crate) enum SnapshotPackWriter {
    Inline(PackWriter),
    Parallel(ParallelWriter),
}

impl SnapshotPackWriter {
    pub(crate) fn new(dir: &Path, codec: PackCodec, parallel: bool) -> io::Result<Self> {
        if parallel {
            Ok(Self::Parallel(ParallelWriter {
                temp: NamedTempFile::new_in(dir)?,
                pages: OrderedPages::new(codec)?,
                raw: Vec::with_capacity(BATCH_BYTES),
                hash: blake3::Hasher::new(),
                bytes: 0,
            }))
        } else {
            Ok(Self::Inline(PackWriter::with_codec(dir, codec)?))
        }
    }

    pub(crate) fn finish(self, dir: &Path) -> io::Result<Pack> {
        match self {
            Self::Inline(writer) => writer.finish(dir),
            Self::Parallel(mut writer) => {
                writer.submit()?;
                writer.pages.drain(&mut writer.temp)?;
                publish_pack(writer.temp, writer.hash, writer.bytes, dir)
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct ParallelWriter {
    temp: NamedTempFile,
    pages: OrderedPages,
    raw: Vec<u8>,
    hash: blake3::Hasher,
    bytes: u64,
}

impl ParallelWriter {
    fn submit(&mut self) -> io::Result<()> {
        if !self.raw.is_empty() {
            self.hash.update(&self.raw);
            self.pages.submit(&mut self.raw, &mut self.temp)?;
        }
        Ok(())
    }
}

impl Write for SnapshotPackWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Inline(writer) => writer.write(data),
            Self::Parallel(writer) => {
                if writer.raw.len() == BATCH_BYTES {
                    writer.submit()?;
                }
                let size = data.len().min(BATCH_BYTES - writer.raw.len());
                writer.raw.extend_from_slice(&data[..size]);
                writer.bytes += size as u64;
                Ok(size)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Inline(writer) => writer.flush(),
            Self::Parallel(writer) => {
                // Keep the partial batch together so a flush cannot change the page layout.
                writer.pages.drain(&mut writer.temp)?;
                writer.temp.flush()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_snapshot_stream_matches_inline_byte_for_byte() -> io::Result<()> {
        let mut state = 0x1c764ea9u32;
        let pattern: Vec<_> = (0..(BATCH_BYTES * 6 + 31))
            .map(|i| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if (i / PAGE) % 2 == 0 { 0 } else { state as u8 }
            })
            .collect();
        for codec in [PackCodec::E8, PackCodec::E8Lz4] {
            for len in [0, PAGE, PAGE + 1, BATCH_BYTES, pattern.len()] {
                let mut expected = None;
                for parallel in [false, true] {
                    let dir = tempfile::tempdir()?;
                    let mut writer = SnapshotPackWriter::new(dir.path(), codec, parallel)?;
                    for (i, data) in pattern[..len].chunks(106).enumerate() {
                        writer.write_all(data)?;
                        if i == 4 || i == 2500 {
                            writer.flush()?;
                        }
                    }
                    let pack = writer.finish(dir.path())?;
                    assert_eq!(pack.bytes, len as u64);
                    assert_eq!(pack.hash.0, *blake3::hash(&pattern[..len]).as_bytes());
                    let encoded = std::fs::read(pack.path(dir.path()))?;
                    match &expected {
                        Some(original) => assert_eq!(original, &encoded),
                        None => expected = Some(encoded),
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn later_batch_can_finish_first_without_reordering_the_file() -> io::Result<()> {
        let mut pages = OrderedPages::default();
        let (first, first_reply) = mpsc::sync_channel(1);
        let (second, second_reply) = mpsc::sync_channel(1);
        pages.pending.extend([first_reply, second_reply]);
        for (sender, value) in [(second, 2), (first, 1)] {
            sender
                .send(Ok(Buffers {
                    raw: Vec::new(),
                    encoded: vec![value],
                }))
                .unwrap();
        }
        let mut output = Vec::new();
        pages.drain(&mut output)?;
        assert_eq!(output, [1, 2]);
        Ok(())
    }

    #[test]
    fn worker_disconnect_and_sink_failure_abort_in_order() -> io::Result<()> {
        let mut pages = OrderedPages::new(PackCodec::E8Lz4)?;
        let mut data = vec![0; PAGE];
        pages.submit(&mut data, &mut io::sink())?;
        assert_eq!(
            pages.drain(&mut &mut [][..]).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );

        let (lost, receiver) = mpsc::sync_channel(1);
        drop(lost);
        pages.pending.push_back(receiver);
        assert!(pages.drain(&mut io::sink()).is_err());
        Ok(())
    }

    #[test]
    fn dropping_unsealed_snapshot_joins_workers_and_discards_tempfile() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let data = vec![29; BATCH_BYTES];
        {
            let mut writer = SnapshotPackWriter::new(dir.path(), PackCodec::E8Lz4, true)?;
            for _ in 0..6 {
                writer.write_all(&data)?;
            }
        }
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
