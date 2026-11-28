//! Sealed groups of parent-linked rooted archives. Accounts use an empty-at-start
//! 64 MiB LRU dictionary of previous values. Transaction wire bytes pass through.
use super::{
    Account, Pack, PackCodec, PackReader, PackWriter, Record, Site, file, invalid, next_record,
    pack_from_manifest, transaction_header,
};
use holosol::file::pack::{PAGE, encode_page};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

const MAGIC: &[u8; 8] = b"HOLODV01";
pub const FORMAT: &str = "holosol-rooted-delta-volume-v1";
const ARCHIVE: &str = "holosol-rooted-archive-v1";
const SUMMARY: &str = "holosol-rooted-observation-v1";
const MANIFEST_LIMIT: usize = 64 * 1024;
pub const MAX_ROOTS: usize = 64;
const CACHE_LIMIT: usize = 64 * 1024 * 1024;
// Includes both tree entries and their allocator overhead. Empty accounts cost
// space too. Charging their metadata keeps the number of keys bounded.
const ENTRY_COST: usize = 256;

struct Cache {
    values: BTreeMap<Site, (u64, Vec<u8>)>,
    age: BTreeMap<u64, Site>,
    used: usize,
    generation: u64,
    limit: usize,
}

impl Cache {
    fn new(limit: usize) -> Self {
        Self {
            values: BTreeMap::new(),
            age: BTreeMap::new(),
            used: 0,
            generation: 0,
            limit,
        }
    }
    fn take(&mut self, key: &Site) -> Option<Vec<u8>> {
        let (age, data) = self.values.remove(key)?;
        self.used -= ENTRY_COST + data.len();
        self.age.remove(&age);
        Some(data)
    }
    fn insert(&mut self, key: Site, data: Vec<u8>) -> io::Result<()> {
        let cost = ENTRY_COST + data.len();
        if cost > self.limit {
            return Ok(());
        }
        while cost > self.limit - self.used {
            let oldest = *self.age.first_key_value().expect("nonempty cache").1;
            self.take(&oldest);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("too many writes in volume"))?;
        self.used += cost;
        self.age.insert(self.generation, key);
        self.values.insert(key, (self.generation, data));
        Ok(())
    }
}

fn field(v: &Value, name: &str) -> io::Result<u64> {
    v[name]
        .as_u64()
        .ok_or_else(|| invalid(format!("invalid {name}")))
}
fn site(v: &Value, name: &str) -> io::Result<Site> {
    let s = v[name]
        .as_str()
        .ok_or_else(|| invalid(format!("missing {name}")))?;
    if s.len() > 44 {
        return Err(invalid(format!("invalid {name}")));
    }
    s.parse().map_err(invalid)
}
fn regular(path: &Path) -> io::Result<u64> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file() {
        return Err(invalid("expected a regular archive file"));
    }
    Ok(m.len())
}
fn manifest_bytes(path: &Path) -> io::Result<Vec<u8>> {
    if regular(path)? > MANIFEST_LIMIT as u64 {
        return Err(invalid("oversized manifest"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MANIFEST_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MANIFEST_LIMIT {
        return Err(invalid("oversized manifest"));
    }
    Ok(bytes)
}
fn parse(bytes: &[u8]) -> io::Result<Value> {
    let (raw, _) = file::decode(bytes).map_err(|e| invalid(e.to_string()))?;
    Ok(serde_json::from_slice(&raw)?)
}
fn read_bytes(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let n = u32::from_le_bytes(super::array(r)?) as usize;
    if n > MANIFEST_LIMIT {
        return Err(invalid("oversized embedded manifest"));
    }
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn write_bytes(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    w.write_all(&(data.len() as u32).to_le_bytes())?;
    w.write_all(data)
}

struct Root {
    slot: u64,
    hash: Site,
    accounts: u64,
    transactions: u64,
    pack: Pack,
}

fn root(archive: &[u8], summary: &[u8], previous: Option<(u64, Site)>) -> io::Result<Root> {
    let mut v = parse(archive)?;
    if v["format"] != ARCHIVE {
        return Err(invalid("expected a rooted archive"));
    }
    let slot = field(&v, "slot")?;
    let hash = site(&v, "blockhash")?;
    let parent = field(&v, "parent_slot")?;
    let parent_hash = site(&v, "parent_blockhash")?;
    if parent >= slot || previous.is_some_and(|tip| tip != (parent, parent_hash)) {
        return Err(invalid("discontinuous rooted bank chain"));
    }
    let accounts = field(&v, "changed_accounts")?;
    let transactions = field(&v, "transactions")?;
    site(&v, "pack_hash")?;
    let pack = pack_from_manifest(&v)?;
    let a = u128::from(accounts);
    let t = u128::from(transactions);
    let len = u128::from(pack.bytes);
    if len < a * 106 + t * 17
        || len > a * (106 + super::MAX_ACCOUNT as u128) + t * (17 + super::MAX_WIRE as u128)
    {
        return Err(invalid("impossible record counts for root pack length"));
    }
    if !summary.is_empty() {
        let obj = v
            .as_object_mut()
            .ok_or_else(|| invalid("invalid root manifest"))?;
        obj.remove("pack_hash");
        obj.remove("pack_bytes");
        obj.insert("format".into(), Value::from(SUMMARY));
        if v != parse(summary)? {
            return Err(invalid("rooted observation disagrees with archive"));
        }
    }
    Ok(Root {
        slot,
        hash,
        accounts,
        transactions,
        pack,
    })
}

// One native writer uses the same codec for its entire pack. E8-LZ4 emits the
// uncompressed E8 representation whenever it would save no rings. A pack
// occupies fewer bytes than legacy E8 iff it contains a compressed page.
fn source_codec(root: &Root, dir: &Path, full_page: u64) -> io::Result<PackCodec> {
    let size = regular(&root.pack.path(dir))?;
    let rest = (root.pack.bytes % PAGE as u64) as usize;
    let tail = if rest == 0 {
        0
    } else {
        encode_page(&vec![0; rest], PackCodec::E8)?.len() as u64
    };
    let legacy =
        u128::from(root.pack.bytes / PAGE as u64) * u128::from(full_page) + u128::from(tail);
    match u128::from(size).cmp(&legacy) {
        std::cmp::Ordering::Equal => Ok(PackCodec::E8),
        std::cmp::Ordering::Less => Ok(PackCodec::E8Lz4),
        std::cmp::Ordering::Greater => Err(invalid("root pack exceeds native E8 geometry")),
    }
}

fn xor(data: &mut [u8], previous: &[u8]) {
    for (byte, old) in data.iter_mut().zip(previous) {
        *byte ^= old;
    }
}

enum Lookup {
    Transaction {
        slot: u64,
        index: u64,
        wire: Option<Vec<u8>>,
    },
    Account {
        key: Site,
        tip: (u64, Site),
        latest: Option<Record>,
    },
}

enum Direction<'a> {
    Encode,
    Decode(Option<&'a mut Lookup>),
}
fn records(
    r: &mut impl Read,
    w: &mut impl Write,
    root: &Root,
    cache: &mut Cache,
    mut dir: Direction<'_>,
) -> io::Result<()> {
    // Limit each root independently; an embedded length cannot consume the
    // next root's framing, even in a damaged or adversarial volume.
    let mut r = r.take(root.pack.bytes);
    let mut last = None;
    for _ in 0..root.accounts {
        let Some(Record::Account {
            slot,
            version,
            key,
            owner,
            balance,
            executable,
            rent_epoch,
            mut data,
        }) = next_record(&mut r)?
        else {
            return Err(invalid("expected native account record"));
        };
        if slot != root.slot || last.is_some_and(|k| key <= k) {
            return Err(invalid("wrong slot or account order"));
        }
        last = Some(key);
        let account = Account {
            key,
            owner,
            balance,
            executable,
            rent_epoch,
            data: &data,
            version,
        };
        w.write_all(&account.header(slot, version)?)?;
        let old = cache.take(&key);
        if let Some(old) = &old {
            xor(&mut data, old);
        }
        w.write_all(&data)?;
        if let Direction::Decode(Some(Lookup::Account {
            key: wanted,
            latest,
            ..
        })) = &mut dir
            && *wanted == key
        {
            *latest = Some(Record::Account {
                slot,
                version,
                key,
                owner,
                balance,
                executable,
                rent_epoch,
                data: data.clone(),
            });
        }
        if let (Direction::Encode, Some(old)) = (&dir, old) {
            xor(&mut data, &old);
        }
        cache.insert(key, data)?;
    }
    for expected in 0..root.transactions {
        let Some(Record::Transaction { index, wire }) = next_record(&mut r)? else {
            return Err(invalid("expected native transaction record"));
        };
        if index != expected {
            return Err(invalid("transaction index out of sequence"));
        }
        let n = usize::try_from(index).map_err(|_| invalid("transaction index out of range"))?;
        w.write_all(&transaction_header(n, wire.len())?)?;
        w.write_all(&wire)?;
        if let Direction::Decode(Some(Lookup::Transaction {
            slot,
            index: wanted,
            wire: found,
        })) = &mut dir
            && *slot == root.slot
            && *wanted == index
        {
            *found = Some(wire);
        }
    }
    if r.limit() != 0 {
        return Err(invalid("root records do not consume declared pack length"));
    }
    Ok(())
}

fn volume_name(first: u64, last: u64) -> String {
    format!("volume-{first}-{last}.holo")
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("invalid manifest directory"))?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if let Err(e) = tmp.persist_noclobber(path) {
        if e.error.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.error);
        }
        if manifest_bytes(path)? != bytes {
            return Err(invalid("conflicting existing manifest"));
        }
    }
    File::open(parent)?.sync_all()
}

fn read_root(
    source: &Path,
    slot: u64,
    previous: Option<(u64, Site)>,
) -> io::Result<(Root, Vec<u8>, Vec<u8>)> {
    let bytes = manifest_bytes(&source.join(format!("archive-{slot}.holo")))?;
    let summary = match manifest_bytes(&source.join(format!("rooted-{slot}.holo"))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Ok(bytes) if bytes.is_empty() => return Err(invalid("empty rooted observation")),
        other => other?,
    };
    let item = root(&bytes, &summary, previous)?;
    if item.slot != slot {
        return Err(invalid("root filename and slot differ"));
    }
    Ok((item, bytes, summary))
}

/// Seal one through 64 rooted banks, in parent order, into a content-addressed
/// native E8-LZ4 stream. Publication of the volume manifest is the commit point.
pub fn compact(source: &Path, slots: &[u64], output: &Path) -> io::Result<PathBuf> {
    if !(1..=MAX_ROOTS).contains(&slots.len()) || slots.windows(2).any(|s| s[0] >= s[1]) {
        return Err(invalid("expected 1..=64 distinct, increasing root slots"));
    }
    fs::create_dir_all(output)?;
    let mut writer = PackWriter::with_codec(output, PackCodec::E8Lz4)?;
    writer.write_all(MAGIC)?;
    writer.write_all(&[slots.len() as u8])?;
    let mut cache = Cache::new(CACHE_LIMIT);
    let mut previous = None;
    let legacy_full_page = encode_page(&vec![0; PAGE], PackCodec::E8)?.len() as u64;
    for &slot in slots {
        let (item, bytes, summary) = read_root(source, slot, previous)?;
        let codec = source_codec(&item, source, legacy_full_page)?;
        writer.write_all(&[match codec {
            PackCodec::E8 => 0,
            PackCodec::E8Lz4 => 1,
        }])?;
        write_bytes(&mut writer, &bytes)?;
        write_bytes(&mut writer, &summary)?;
        let mut reader = PackReader::open(source, &item.pack)?;
        records(
            &mut reader,
            &mut writer,
            &item,
            &mut cache,
            Direction::Encode,
        )?;
        if reader.read(&mut [0])? != 0 {
            return Err(invalid("trailing bytes in root pack"));
        }
        previous = Some((item.slot, item.hash));
    }
    drop(cache);
    let pack = writer.finish(output)?;
    let first = slots[0];
    let last = slots[slots.len() - 1];
    let path = output.join(volume_name(first, last));
    let meta = json!({"format":FORMAT,"first_slot":first,"last_slot":last,"root_count":slots.len(),"pack_hash":pack.hash.to_string(),"pack_bytes":pack.bytes});
    // End-to-end sealing reads the native stream back and checks every
    // reconstructed pack against its original manifest before publishing.
    if unpack_manifest(&path, &meta, None, None)? != slots {
        return Err(invalid("sealed volume does not reproduce its source roots"));
    }
    publish(&path, &file::encode(&serde_json::to_vec(&meta)?, 64, 4))?;
    Ok(path)
}

fn unpack(path: &Path, out: Option<&Path>, lookup: Option<&mut Lookup>) -> io::Result<Vec<u64>> {
    unpack_manifest(path, &parse(&manifest_bytes(path)?)?, out, lookup)
}

fn unpack_manifest(
    path: &Path,
    meta: &Value,
    out: Option<&Path>,
    mut lookup: Option<&mut Lookup>,
) -> io::Result<Vec<u64>> {
    let first = field(meta, "first_slot")?;
    let last = field(meta, "last_slot")?;
    let count = field(meta, "root_count")?;
    let name = volume_name(first, last);
    if meta["format"] != FORMAT
        || !(1..=MAX_ROOTS as u64).contains(&count)
        || first > last
        || path.file_name() != Some(name.as_ref())
    {
        return Err(invalid("invalid volume manifest or noncanonical filename"));
    }
    site(meta, "pack_hash")?;
    let pack = pack_from_manifest(meta)?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing volume directory"))?;
    regular(&pack.path(parent))?;
    let mut reader = PackReader::open(parent, &pack)?;
    if super::array::<8>(&mut reader)? != *MAGIC
        || u64::from(super::array::<1>(&mut reader)?[0]) != count
    {
        return Err(invalid("volume header does not match its manifest"));
    }
    let mut previous = match lookup.as_deref() {
        Some(Lookup::Account { tip, .. }) => Some(*tip),
        _ => None,
    };
    let mut slots = Vec::with_capacity(count as usize);
    let mut cache = Cache::new(CACHE_LIMIT);
    for n in 0..count {
        let codec = match super::array::<1>(&mut reader)? {
            [0] => PackCodec::E8,
            [1] => PackCodec::E8Lz4,
            _ => return Err(invalid("invalid root codec")),
        };
        let bytes = read_bytes(&mut reader)?;
        let summary = read_bytes(&mut reader)?;
        let item = root(&bytes, &summary, previous)?;
        if (n == 0 && item.slot != first) || (n + 1 == count && item.slot != last) {
            return Err(invalid("volume endpoint mismatch"));
        }
        if let Some(out) = out {
            let mut w = PackWriter::with_codec(out, codec)?;
            records(
                &mut reader,
                &mut w,
                &item,
                &mut cache,
                Direction::Decode(None),
            )?;
            let got = w.finish(out)?;
            if got.hash != item.pack.hash || got.bytes != item.pack.bytes {
                return Err(invalid("reconstructed root pack hash mismatch"));
            }
            publish(&out.join(format!("archive-{}.holo", item.slot)), &bytes)?;
            if !summary.is_empty() {
                publish(&out.join(format!("rooted-{}.holo", item.slot)), &summary)?;
            }
        } else {
            let mut hash = blake3::Hasher::new();
            records(
                &mut reader,
                &mut hash,
                &item,
                &mut cache,
                Direction::Decode(lookup.as_deref_mut()),
            )?;
            if hash.finalize().as_bytes() != &item.pack.hash.0 {
                return Err(invalid("reconstructed root pack hash mismatch"));
            }
        }
        slots.push(item.slot);
        previous = Some((item.slot, item.hash));
    }
    if reader.read(&mut [0])? != 0 {
        return Err(invalid("trailing volume data"));
    }
    if let Some(Lookup::Account { tip, .. }) = lookup {
        *tip = previous.ok_or_else(|| invalid("empty account history volume"))?;
    }
    Ok(slots)
}

/// Fully reconstruct and verify each native logical pack hash without writing.
pub fn verify(volume: &Path) -> io::Result<Vec<u64>> {
    unpack(volume, None, None)
}

/// Read one original signed transaction directly from the cold stream. The
/// entire volume and every reconstructed root are authenticated before the
/// result or a missing-record response is returned.
pub fn transaction(volume: &Path, slot: u64, index: u64) -> io::Result<Vec<u8>> {
    let mut lookup = Lookup::Transaction {
        slot,
        index,
        wire: None,
    };
    unpack(volume, None, Some(&mut lookup))?;
    match lookup {
        Lookup::Transaction {
            wire: Some(wire), ..
        } => Ok(wire),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "transaction not in volume",
        )),
    }
}

/// Continue a verified account history across a sealed volume. An absent write
/// preserves the caller's previous account, while a zero-lamport write deletes it.
pub fn account_after(
    volume: &Path,
    key: Site,
    parent: (u64, Site),
) -> io::Result<((u64, Site), Option<Record>)> {
    let mut lookup = Lookup::Account {
        key,
        tip: parent,
        latest: None,
    };
    unpack(volume, None, Some(&mut lookup))?;
    match lookup {
        Lookup::Account { tip, latest, .. } => Ok((tip, latest)),
        _ => unreachable!(),
    }
}

/// Atomically publish all reconstructed packs and original manifests after
/// verification of every root and the enclosing pack. The destination must be
/// new or empty. Existing archive contents are never replaced.
pub fn expand(volume: &Path, destination: &Path) -> io::Result<Vec<u64>> {
    staged_directory(destination, |out| unpack(volume, Some(out), None))
}

fn staged_directory<T>(
    destination: &Path,
    write: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    match fs::symlink_metadata(destination) {
        Ok(m) if !m.is_dir() || destination.read_dir()?.next().is_some() => {
            return Err(invalid("destination must be new or empty"));
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = TempDir::new_in(parent)?;
    let result = write(staging.path())?;
    fs::rename(staging.path(), destination)?;
    File::open(parent)?.sync_all()?;
    Ok(result)
}

/// Change the physical page codec of witnessed, parent-linked roots. Every
/// source stream must match its manifest. The original manifest bytes and
/// decoded transaction and account bytes are preserved.
pub fn reframe(
    source: &Path,
    slots: &[u64],
    destination: &Path,
    codec: PackCodec,
) -> io::Result<()> {
    if slots.is_empty() {
        return Err(invalid("expected at least one rooted slot"));
    }
    staged_directory(destination, |out| {
        let mut previous = None;
        for &slot in slots {
            let (item, bytes, summary) = read_root(source, slot, previous)?;
            regular(&item.pack.path(source))?;
            let mut reader = PackReader::open(source, &item.pack)?;
            let mut writer = PackWriter::with_codec(out, codec)?;
            io::copy(&mut reader, &mut writer)?;
            let result = writer.finish(out)?;
            if result.hash != item.pack.hash || result.bytes != item.pack.bytes {
                return Err(invalid("reframed root pack differs from source"));
            }
            publish(&out.join(format!("archive-{slot}.holo")), &bytes)?;
            if !summary.is_empty() {
                publish(&out.join(format!("rooted-{slot}.holo")), &summary)?;
            }
            previous = Some((slot, item.hash));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_wire(slot: u64) -> Vec<u8> {
        use ed25519_dalek::{Signer, SigningKey};
        use solana_message::{Message, MessageHeader, VersionedMessage};
        use solana_transaction::versioned::VersionedTransaction;

        let signer = SigningKey::from_bytes(&[5; 32]);
        let message = VersionedMessage::Legacy(Message {
            header: MessageHeader {
                num_required_signatures: 1,
                ..Default::default()
            },
            account_keys: vec![signer.verifying_key().to_bytes().into()],
            recent_blockhash: Site::of(&slot.to_le_bytes()).0.into(),
            ..Default::default()
        });
        let sig = signer.sign(&wincode::serialize(&message).unwrap());
        wincode::serialize(&VersionedTransaction {
            signatures: vec![sig.to_bytes().into()],
            message,
        })
        .unwrap()
    }

    fn write_root(source: &Path, slot: u64, parent: u64, codec: PackCodec, data: &[u8]) {
        let key = Site::of(b"test account");
        let mut out = PackWriter::with_codec(source, codec).unwrap();
        let account = Account {
            key,
            owner: Site::of(b"owner"),
            balance: 10 + slot,
            executable: false,
            rent_epoch: u64::MAX,
            version: 3,
            data,
        };
        out.write_all(&account.header(slot, 3).unwrap()).unwrap();
        out.write_all(data).unwrap();
        let wire = signed_wire(slot);
        out.write_all(&transaction_header(0, wire.len()).unwrap())
            .unwrap();
        out.write_all(&wire).unwrap();
        let pack = out.finish(source).unwrap();
        let mut v = json!({"format":SUMMARY,"slot":slot,"parent_slot":parent,"blockhash":Site::of(&slot.to_le_bytes()).to_string(),
            "parent_blockhash":Site::of(&parent.to_le_bytes()).to_string(),"changed_accounts":1,"transactions":1});
        let put = |name: &str, v: &Value| {
            fs::write(
                source.join(format!("{name}-{slot}.holo")),
                file::encode(&serde_json::to_vec(v).unwrap(), 64, 4),
            )
            .unwrap()
        };
        put("rooted", &v);
        v["format"] = json!(ARCHIVE);
        v["pack_hash"] = json!(pack.hash.to_string());
        v["pack_bytes"] = json!(pack.bytes);
        put("archive", &v);
    }

    #[test]
    fn restores_legacy_and_compressed_roots_and_their_original_manifest_bytes() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("native");
        fs::create_dir(&source).unwrap();
        let mut data = vec![0; PAGE * 2 + 9];
        blake3::Hasher::new()
            .update(b"account fixture")
            .finalize_xof()
            .fill(&mut data);
        let slots = [100, 102, 103, 107, 108, 110];
        let mut parent = 90;
        for (i, &slot) in slots.iter().enumerate() {
            data[0] = i as u8;
            if i == 3 {
                data.truncate(PAGE);
            }
            if i == 4 {
                data.resize(PAGE * 2, 0);
            }
            write_root(
                &source,
                slot,
                parent,
                if i % 2 == 0 {
                    PackCodec::E8
                } else {
                    PackCodec::E8Lz4
                },
                &data,
            );
            parent = slot;
        }
        let cold = base.path().join("cold");
        let volume = compact(&source, &slots, &cold).unwrap();
        assert_eq!(compact(&source, &slots, &cold).unwrap(), volume);
        assert_eq!(verify(&volume).unwrap(), slots);
        let dest = base.path().join("restored");
        assert_eq!(expand(&volume, &dest).unwrap(), slots);
        for f in fs::read_dir(&source).unwrap() {
            let f = f.unwrap();
            assert_eq!(
                fs::read(f.path()).unwrap(),
                fs::read(dest.join(f.file_name())).unwrap()
            );
        }
        assert!(expand(&volume, &dest).is_err());
        let size = |p: &Path| {
            fs::read_dir(p)
                .unwrap()
                .map(|x| x.unwrap().metadata().unwrap().len())
                .sum::<u64>()
        };
        assert!(size(&cold) < size(&source) / 2);
        // A subset starts cold too, regardless of preceding root existence.
        let subset = compact(&source, &slots[3..], &cold).unwrap();
        assert_eq!(verify(&subset).unwrap(), slots[3..]);
    }

    #[test]
    fn reframe_restores_exact_native_bytes_and_rejects_incomplete_chains() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("legacy");
        let compacted = tmp.path().join("compact");
        let restored = tmp.path().join("restored");
        fs::create_dir(&original).unwrap();
        for (slot, parent) in [(8, 6), (11, 8)] {
            write_root(&original, slot, parent, PackCodec::E8, &vec![31; PAGE + 17]);
        }
        let slots = [8, 11];
        reframe(&original, &slots, &compacted, PackCodec::E8Lz4).unwrap();
        reframe(&compacted, &slots, &restored, PackCodec::E8).unwrap();
        let item = read_root(&original, 8, None).unwrap().0;
        assert!(
            fs::metadata(item.pack.path(&compacted)).unwrap().len()
                < fs::metadata(item.pack.path(&original)).unwrap().len()
        );
        for file in original.read_dir().unwrap() {
            let file = file.unwrap();
            assert_eq!(
                fs::read(file.path()).unwrap(),
                fs::read(restored.join(file.file_name())).unwrap()
            );
        }
        assert!(reframe(&original, &slots, &restored, PackCodec::E8).is_err());
        let invalid = tmp.path().join("invalid");
        assert!(reframe(&original, &[11, 8], &invalid, PackCodec::E8).is_err());
        let item = read_root(&compacted, 11, None).unwrap().0;
        fs::OpenOptions::new()
            .append(true)
            .open(item.pack.path(&compacted))
            .unwrap()
            .write_all(&[1])
            .unwrap();
        assert!(reframe(&compacted, &slots, &invalid, PackCodec::E8).is_err());
        assert!(!invalid.exists());
    }

    #[test]
    fn volume_rejects_broken_ancestry_and_mismatched_hash_before_publication() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("native");
        fs::create_dir(&source).unwrap();
        write_root(&source, 1, 0, PackCodec::E8, b"a");
        write_root(&source, 4, 2, PackCodec::E8, b"b");
        let cold = base.path().join("cold");
        assert!(compact(&source, &[1, 4], &cold).is_err());
        assert!(!cold.join(volume_name(1, 4)).exists());
        let path = compact(&source, &[1], &cold).unwrap();
        let badname = cold.join("volume-01-1.holo");
        fs::copy(&path, &badname).unwrap();
        assert!(verify(&badname).is_err());
        let mut meta = parse(&manifest_bytes(&path).unwrap()).unwrap();
        let pack = pack_from_manifest(&meta).unwrap();
        let mut bytes = Vec::new();
        PackReader::open(&cold, &pack)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        // Re-seal the outer stream with a wrong reconstructed transaction byte.
        *bytes.last_mut().unwrap() ^= 1;
        let mut w = PackWriter::with_codec(&cold, PackCodec::E8Lz4).unwrap();
        w.write_all(&bytes).unwrap();
        let replaced = w.finish(&cold).unwrap();
        meta["pack_hash"] = json!(replaced.hash.to_string());
        meta["pack_bytes"] = json!(replaced.bytes);
        fs::write(
            &path,
            file::encode(&serde_json::to_vec(&meta).unwrap(), 64, 4),
        )
        .unwrap();
        assert!(verify(&path).is_err());
        let dest = base.path().join("new");
        assert!(expand(&path, &dest).is_err());
        assert!(!dest.exists());
        assert!(compact(&source, &[], &cold).is_err());
        assert!(compact(&source, &[1; 65], &cold).is_err());
        assert!(read_bytes(&mut &u32::MAX.to_le_bytes()[..]).is_err());
    }

    #[test]
    fn reads_signed_wire_and_authenticates_subsequent_roots_and_trailing_bytes() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("roots");
        fs::create_dir(&source).unwrap();
        write_root(&source, 2, 1, PackCodec::E8, b"first");
        write_root(&source, 4, 2, PackCodec::E8Lz4, b"second");
        let cold = base.path().join("cold");
        let manifest = compact(&source, &[2, 4], &cold).unwrap();
        let parent = (1, Site::of(&1_u64.to_le_bytes()));
        let end = (4, Site::of(&4_u64.to_le_bytes()));
        let key = Site::of(b"test account");
        let latest = Record::Account {
            slot: 4,
            version: 3,
            key,
            owner: Site::of(b"owner"),
            balance: 14,
            executable: false,
            rent_epoch: u64::MAX,
            data: b"second".to_vec(),
        };
        assert_eq!(
            account_after(&manifest, key, parent).unwrap(),
            (end, Some(latest))
        );
        assert_eq!(
            account_after(&manifest, Site::of(b"unchanged"), parent).unwrap(),
            (end, None)
        );
        for invalid_parent in [(2, parent.1), (1, Site::of(b"another fork"))] {
            assert_eq!(
                account_after(&manifest, key, invalid_parent)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        let wire = transaction(&manifest, 2, 0).unwrap();
        assert_eq!(wire, signed_wire(2));
        assert!(holosol::tx::Transaction::parse(&wire).unwrap().verify());
        assert_eq!(transaction(&manifest, 4, 0).unwrap(), signed_wire(4));
        assert_eq!(
            transaction(&manifest, 3, 0).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            transaction(&manifest, 2, u64::MAX).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );

        let original_manifest = manifest_bytes(&manifest).unwrap();
        let mut meta = parse(&original_manifest).unwrap();
        let original = pack_from_manifest(&meta).unwrap();
        let mut bytes = Vec::new();
        PackReader::open(&cold, &original)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        // These variants each have a valid outer hash. The first damages an
        // unrequested, later root. The second adds an unexpected logical byte.
        for tail in [false, true] {
            let mut changed = bytes.clone();
            if tail {
                changed.push(255);
            } else {
                *changed.last_mut().unwrap() ^= 1;
            }
            let mut writer = PackWriter::with_codec(&cold, PackCodec::E8Lz4).unwrap();
            writer.write_all(&changed).unwrap();
            let mutated = writer.finish(&cold).unwrap();
            meta["pack_hash"] = json!(mutated.hash.to_string());
            meta["pack_bytes"] = json!(mutated.bytes);
            fs::write(
                &manifest,
                file::encode(&serde_json::to_vec(&meta).unwrap(), 64, 4),
            )
            .unwrap();
            assert_eq!(
                transaction(&manifest, 2, 0).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            for requested in [key, Site::of(b"unchanged")] {
                assert_eq!(
                    account_after(&manifest, requested, parent)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
            assert_eq!(
                transaction(&manifest, 3, 0).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        fs::write(&manifest, original_manifest).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(original.path(&cold))
            .unwrap()
            .write_all(&[1])
            .unwrap();
        assert_eq!(
            transaction(&manifest, 2, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn cache_is_bounded_with_empty_accounts_and_length_changes() {
        let mut c = Cache::new(2 * (ENTRY_COST + 4));
        let a = Site([1; 32]);
        let b = Site([2; 32]);
        let d = Site([3; 32]);
        c.insert(a, vec![0; 4]).unwrap();
        c.insert(b, vec![1; 4]).unwrap();
        assert_eq!(c.take(&a), Some(vec![0; 4]));
        c.insert(a, vec![]).unwrap();
        c.insert(d, vec![2; 4]).unwrap();
        assert!(c.take(&b).is_none());
        assert_eq!(c.take(&a), Some(vec![]));
        assert_eq!(c.take(&d), Some(vec![2; 4]));
        assert_eq!(c.used, 0);
        c.insert(a, vec![3; 999]).unwrap();
        assert!(c.values.is_empty());
    }
}
