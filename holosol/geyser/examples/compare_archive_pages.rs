//! Compare on-disk representations of one parent-linked sequence of finalized packs.
//! Run on the filesystem and mount options used by the archive.
use holosol_geyser::archive::{self, PackCodec, PackReader, PackWriter};
use std::{
    env,
    error::Error,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::Instant,
};

// Linux exposes nanoseconds spent executing this thread, including system calls.
fn thread_cpu_ns() -> Option<u64> {
    fs::read_to_string("/proc/thread-self/schedstat")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn stream(input: &mut File, mut write: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    let mut buf = [0; 16_384];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        write(&buf[..n])?;
    }
}

// Match the production pack writer's hash, durable file publication and directory sync.
// Copy through userspace so that a kernel reflink cannot skip the plain write.
fn write_plain(input: &mut File, path: &Path, pack: &archive::Pack) -> Result<(), Box<dyn Error>> {
    let dir = path.parent().ok_or("missing output directory")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    let mut hash = blake3::Hasher::new();
    stream(input, |bytes| {
        hash.update(bytes);
        file.write_all(bytes)
    })?;
    if hash.finalize().as_bytes() != &pack.hash.0 {
        return Err("plain stream hash differs".into());
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn compare(input: &mut File, actual: &mut impl Read) -> Result<(), Box<dyn Error>> {
    input.rewind()?;
    let mut buf = [0; 16_384];
    stream(input, |expected| {
        let got = &mut buf[..expected.len()];
        actual.read_exact(got)?;
        if got != expected {
            return Err(io::Error::other(
                "decoded bytes differ from finalized source",
            ));
        }
        Ok(())
    })?;
    if actual.read(&mut buf)? != 0 {
        return Err("trailing output bytes".into());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1).peekable();
    let order_offset = if args.next_if(|arg| arg == "--layout-offset").is_some() {
        let value = args.next().ok_or("missing layout offset")?;
        let n = value
            .to_str()
            .ok_or("invalid layout offset")?
            .parse::<usize>()?;
        if n >= 3 {
            return Err("layout offset must be 0, 1 or 2".into());
        }
        n
    } else {
        0
    };
    let mut args = args.map(PathBuf::from);
    let output = args
        .next()
        .ok_or("expected a new output directory and rooted manifests")?;
    let manifests: Vec<_> = args.collect();
    if manifests.is_empty() {
        return Err("supply at least one archive-SLOT.holo in parent order".into());
    }
    fs::create_dir(&output)?;
    let layouts = [
        ("plain", None),
        ("e8", Some(PackCodec::E8)),
        ("e8-lz4", Some(PackCodec::E8Lz4)),
    ];
    for (name, _) in layouts {
        fs::create_dir(output.join(name))?;
    }
    let mut parent: Option<(u64, String)> = None;
    for (sequence, path) in manifests.into_iter().enumerate() {
        let (root, _) = archive::manifest(&path)?;
        if root["format"] != "holosol-rooted-archive-v1" {
            return Err("expected a finalized root manifest".into());
        }
        let slot = root["slot"].as_u64().ok_or("invalid root slot")?;
        if let Some((parent_slot, ref hash)) = parent
            && (root["parent_slot"].as_u64() != Some(parent_slot)
                || slot <= parent_slot
                || root["parent_blockhash"].as_str() != Some(hash.as_str()))
        {
            return Err("discontinuous input chain".into());
        }
        parent = Some((
            slot,
            root["blockhash"]
                .as_str()
                .ok_or("missing blockhash")?
                .to_owned(),
        ));
        let pack = archive::pack_from_manifest(&root)?;
        let source = path.parent().ok_or("missing archive directory")?;
        let mut original = PackReader::open(source, &pack)?;
        let mut input = tempfile::tempfile_in(&output)?;
        let count = io::copy(&mut original, &mut input)?;
        if count != pack.bytes {
            return Err("source pack length mismatch".into());
        }

        for offset in 0..layouts.len() {
            let (name, codec) = layouts[(sequence + offset + order_offset) % layouts.len()];
            let dest = output.join(name);
            let path = if codec.is_some() {
                pack.path(&dest)
            } else {
                dest.join(format!("slot-{slot}.raw"))
            };
            input.rewind()?;
            let cpu_start = thread_cpu_ns();
            let start = Instant::now();
            if let Some(codec) = codec {
                let mut writer = PackWriter::with_codec(&dest, codec)?;
                stream(&mut input, |bytes| writer.write_all(bytes))?;
                let written = writer.finish(&dest)?;
                if written.hash != pack.hash || written.bytes != count {
                    return Err("encoder changed the logical stream".into());
                }
            } else {
                write_plain(&mut input, &path, &pack)?;
            }
            let write_time = start.elapsed();
            let thread_nanos = thread_cpu_ns()
                .zip(cpu_start)
                .and_then(|(end, start)| end.checked_sub(start));
            if codec.is_some() {
                let mut reader = PackReader::open(&dest, &pack)?;
                compare(&mut input, &mut reader)?;
                if reader.healed.any() {
                    return Err("new pack needed repair".into());
                }
            } else {
                compare(&mut input, &mut File::open(&path)?)?;
            }
            let result = serde_json::json!({
                "slot": slot, "hash": pack.hash.to_string(), "codec": name,
                "source_bytes": count, "file_bytes": fs::metadata(path)?.len(),
                "write_and_sync_micros": write_time.as_micros(), "writer_thread_cpu_nanos": thread_nanos
            });
            writeln!(std::io::stdout().lock(), "{result}")?;
        }
    }
    Ok(())
}
