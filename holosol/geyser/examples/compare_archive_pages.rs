//! Compare on-disk representations of one parent-linked sequence of finalized packs.
//! Run on the filesystem and mount options used by the archive.
use holosol_geyser::archive::{self, PackCodec, PackReader, PackWriter};
use std::{
    env,
    error::Error,
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    time::Instant,
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let output = args
        .next()
        .ok_or("expected a new output directory and rooted manifests")?;
    let manifests: Vec<_> = args.collect();
    if manifests.is_empty() {
        return Err("supply at least one archive-SLOT.holo in parent order".into());
    }
    fs::create_dir(&output)?;
    let plain = output.join("plain");
    let layouts = [("e8", PackCodec::E8), ("e8-lz4", PackCodec::E8Lz4)];
    fs::create_dir(&plain)?;
    for (name, _) in layouts {
        fs::create_dir(output.join(name))?;
    }
    let mut parent: Option<(u64, String)> = None;
    let mut buf = [0; 16384];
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
        let raw_path = plain.join(format!("slot-{slot}.raw"));
        let mut raw = File::create_new(&raw_path)?;
        let count = std::io::copy(&mut original, &mut raw)?;
        if count != pack.bytes {
            return Err("source pack length mismatch".into());
        }
        raw.sync_all()?;
        drop(raw);

        for offset in 0..2 {
            let (name, codec) = layouts[(sequence + offset) % 2];
            let dest = output.join(name);
            let mut input = File::open(&raw_path)?;
            let start = Instant::now();
            let mut writer = PackWriter::with_codec(&dest, codec)?;
            std::io::copy(&mut input, &mut writer)?;
            let written = writer.finish(&dest)?;
            let write_time = start.elapsed();
            if written.hash != pack.hash || written.bytes != count {
                return Err("encoder changed the logical stream".into());
            }
            let mut compare = File::open(&raw_path)?;
            let mut reader = PackReader::open(&dest, &written)?;
            let mut recovered = [0; 16384];
            loop {
                let n = compare.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                reader.read_exact(&mut recovered[..n])?;
                if buf[..n] != recovered[..n] {
                    return Err("decoded bytes differ from finalized source".into());
                }
            }
            if reader.read(&mut buf)? != 0 || reader.healed.any() {
                return Err("new pack trailed its source or needed repair".into());
            }
            let result = serde_json::json!({
                "slot": slot, "hash": pack.hash.to_string(), "codec": name,
                "source_bytes": count, "file_bytes": fs::metadata(written.path(&dest))?.len(),
                "write_and_sync_micros": write_time.as_micros()
            });
            writeln!(std::io::stdout().lock(), "{result}")?;
        }
    }
    Ok(())
}
