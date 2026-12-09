//! What the node keeps at rest, as holo files in one directory.
//!
//! - `root.holo`: the root, its blockhash, and the screen at the root. Writing
//!   it is the commit. The screen is the sum of every relation since the node
//!   first started, so it is the one thing that cannot be fetched again; the
//!   generation before it is kept as `root.prev.holo`.
//! - `block-<slot>.holo`: one pending block, a relation to a ring. Its first
//!   ring names the block's boundary, and a block is taken back only if its
//!   relations still sum to it. A pending block that cannot be read is
//!   dropped: it is above the root, so the cluster still has it.
//!
//! Files are replaced whole, by rename. Only the root record is forced to the
//! medium before it is renamed into place: a torn block file reads as damage
//! and is fetched again, a torn root record would be the loss of the screen.

use {
    crate::{
        diamond::{Diamond, Pending, Relation},
        file::{self, Healed},
        screen::{relations_term, LtHash, Screen},
        site::Site,
        Slot,
    },
    std::{
        collections::BTreeSet,
        fmt, fs,
        io::{self, Write},
        path::PathBuf,
    },
};

const ROOT: &str = "root.holo";
const PREVIOUS: &str = "root.prev.holo";
/// The root record is small and cannot be replaced, so it is cut fine and
/// summed in pairs: any 4 KiB of it that is lost is rebuilt.
const ROOT_RECORD: usize = 64;
const ROOT_GROUP: usize = 2;
const BLOCK_GROUP: usize = 16;

struct Root {
    /// The first root this node ever had. The screen sums what came after.
    origin: Slot,
    slot: Slot,
    /// The root block's hash, if the node saw that block.
    hash: Option<Site>,
    screen: Screen,
}

impl Root {
    const BYTES: usize = 8 + 8 + 32 + 2 * LtHash::BYTES;

    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(Self::BYTES);
        bytes.extend(self.origin.to_le_bytes());
        bytes.extend(self.slot.to_le_bytes());
        bytes.extend(self.hash.unwrap_or_default().0);
        bytes.extend(self.screen.local.to_bytes());
        bytes.extend(self.screen.nonlocal.to_bytes());
        bytes
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        let hash = Site(bytes[16..48].try_into().ok()?);
        let (local, nonlocal) = bytes[48..].split_at(LtHash::BYTES);
        Some(Self {
            origin: u64::from_le_bytes(bytes[..8].try_into().ok()?),
            slot: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            hash: (hash != Site::default()).then_some(hash),
            screen: Screen {
                local: LtHash::from_bytes(local)?,
                nonlocal: LtHash::from_bytes(nonlocal)?,
            },
        })
    }
}

/// A pending block as records: a head naming the block and its boundary, then
/// its relations.
fn block_to_bytes(block: &Pending) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((block.relations.len() + 1) * Relation::BYTES);
    bytes.extend(block.slot.to_le_bytes());
    bytes.extend(block.parent.to_le_bytes());
    bytes.extend((block.relations.len() as u64).to_le_bytes());
    bytes.extend(block.term.checksum().0);
    bytes.resize(Relation::BYTES, 0);
    for relation in block.relations {
        bytes.extend(relation.to_bytes());
    }
    bytes
}

/// The parent and relations of the block written for `slot`, if they still
/// sum to the boundary it was written with.
fn block_from_bytes(slot: Slot, bytes: &[u8]) -> Result<(Slot, Vec<Relation>), String> {
    let malformed = || "not a block record".to_string();
    let mut records = bytes.chunks_exact(Relation::BYTES);
    let head = records.next().ok_or_else(malformed)?;
    let number = |at: usize| u64::from_le_bytes(head[at..at + 8].try_into().expect("8 bytes"));
    let relations: Vec<Relation> = records
        .by_ref()
        .map(Relation::from_bytes)
        .collect::<Option<_>>()
        .ok_or_else(malformed)?;
    if !records.remainder().is_empty() || number(0) != slot || number(16) != relations.len() as u64
    {
        return Err(malformed());
    }
    if relations_term(&relations).checksum().0 != head[24..56] {
        return Err("its relations do not sum to its boundary".to_string());
    }
    Ok((number(8), relations))
}

fn block_name(slot: Slot) -> String {
    format!("block-{slot}.holo")
}

fn block_slot(name: &str) -> Option<Slot> {
    name.strip_prefix("block-")?
        .strip_suffix(".holo")?
        .parse()
        .ok()
}

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    /// A root record is there, but neither generation of it can be read.
    Root(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::Root(why) => write!(f, "the root record is lost ({why})"),
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// What was at rest.
pub struct Loaded {
    pub diamond: Diamond,
    /// The first root this node ever had. The screen sums what came after.
    pub origin: Slot,
    /// The root block's hash, if the node saw that block.
    pub root_hash: Option<Site>,
    /// What reading the files had to repair.
    pub healed: Healed,
    /// The newest root record was lost, and the one before it was used.
    pub fell_back: bool,
    /// Pending blocks at rest that could not be taken back, and why.
    pub dropped: Vec<(Slot, String)>,
}

impl fmt::Display for Loaded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending: Vec<String> = self
            .diamond
            .pending()
            .iter()
            .map(|block| format!("{} ({} relations)", block.slot, block.relations.len()))
            .collect();
        write!(
            f,
            "root {}, following since {}; screen {}; pending: {}",
            self.diamond.root(),
            self.origin,
            self.diamond.screen().nonlocal.checksum(),
            if pending.is_empty() {
                "none".to_string()
            } else {
                pending.join(", ")
            },
        )?;
        if self.fell_back {
            write!(
                f,
                "\n  the newest root record was lost; this is the one before it"
            )?;
        }
        if self.healed.any() {
            write!(f, "\n  healed: {}", self.healed)?;
        }
        for (slot, why) in &self.dropped {
            write!(f, "\n  dropped block {slot}: {why}")?;
        }
        Ok(())
    }
}

/// What a sync changed at rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    pub blocks_written: usize,
    pub blocks_removed: usize,
    pub root_written: bool,
}

pub struct Store {
    dir: PathBuf,
    _writer_lock: Option<fs::File>,
    origin: Option<Slot>,
    /// The slot of the root record at rest, when it is whole and current.
    root: Option<Slot>,
    /// Whether `root.holo` holds a generation worth keeping as the previous.
    rotate: bool,
    /// Slots with a block file at rest, whatever its state.
    at_rest: BTreeSet<Slot>,
    /// Those whose file is known to hold the pending block, whole.
    clean: BTreeSet<Slot>,
}

impl Store {
    /// The store in `dir`, which is made if it is not there.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        Self::open_dir(dir.into(), false)
    }

    /// Opens the store for a follower. The OS releases the exclusive lock if
    /// the process exits between two checkpoint writes.
    pub fn open_writer(dir: impl Into<PathBuf>) -> io::Result<Self> {
        Self::open_dir(dir.into(), true)
    }

    fn open_dir(dir: PathBuf, writer: bool) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let writer_lock = if writer {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(".writer.lock"))?;
            file.try_lock().map_err(|err| {
                io::Error::other(format!("cannot lock {} for writing: {err}", dir.display()))
            })?;
            Some(file)
        } else {
            None
        };
        let mut at_rest = BTreeSet::new();
        for entry in fs::read_dir(&dir)? {
            if let Some(slot) = entry?.file_name().to_str().and_then(block_slot) {
                at_rest.insert(slot);
            }
        }
        Ok(Self {
            dir,
            _writer_lock: writer_lock,
            origin: None,
            root: None,
            rotate: false,
            at_rest,
            clean: BTreeSet::new(),
        })
    }

    /// A root record. `Ok(None)` if the file is not there.
    fn read_root(&self, name: &str) -> Result<Option<(Root, Healed)>, String> {
        let stored = match fs::read(self.dir.join(name)) {
            Ok(stored) => stored,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.to_string()),
        };
        let (bytes, healed) = file::decode(&stored).map_err(|err| err.to_string())?;
        let root = Root::from_bytes(&bytes).ok_or("not a root record")?;
        Ok(Some((root, healed)))
    }

    fn read_block(&self, slot: Slot) -> Result<(Slot, Vec<Relation>, Healed), String> {
        let stored = fs::read(self.dir.join(block_name(slot))).map_err(|err| err.to_string())?;
        let (bytes, healed) = file::decode(&stored).map_err(|err| err.to_string())?;
        let (parent, relations) = block_from_bytes(slot, &bytes)?;
        Ok((parent, relations, healed))
    }

    /// Reads what is at rest, changing nothing. `Ok(None)` if nothing is.
    pub fn load(&mut self) -> Result<Option<Loaded>, StoreError> {
        let newest = self.read_root(ROOT);
        let (root, mut healed, fell_back) = match newest {
            Ok(Some((root, healed))) => (root, healed, false),
            newest => match (newest, self.read_root(PREVIOUS)) {
                (_, Ok(Some((root, healed)))) => (root, healed, true),
                (Ok(None), Ok(None)) if self.at_rest.is_empty() => return Ok(None),
                (newest, previous) => {
                    let why = |read: Result<Option<(Root, Healed)>, String>| match read {
                        Ok(_) => "missing".to_string(),
                        Err(why) => why,
                    };
                    return Err(StoreError::Root(format!(
                        "{ROOT}: {}; {PREVIOUS}: {}",
                        why(newest),
                        why(previous)
                    )));
                }
            },
        };
        let whole = !fell_back && !healed.any();

        // Pending blocks, oldest first, so each finds its parent in place.
        let mut diamond = Diamond::restore(root.slot, root.screen);
        let mut dropped = Vec::new();
        self.clean.clear();
        let slots: Vec<Slot> = self
            .at_rest
            .range((
                std::ops::Bound::Excluded(root.slot),
                std::ops::Bound::Unbounded,
            ))
            .copied()
            .collect();
        for slot in slots {
            let taken = self
                .read_block(slot)
                .and_then(|(parent, relations, healed)| {
                    diamond
                        .extend(slot, parent, relations)
                        .map(|()| healed)
                        .map_err(|err| err.to_string())
                });
            match taken {
                Ok(block) => {
                    if !block.any() {
                        self.clean.insert(slot);
                    }
                    healed.add(&block);
                }
                Err(why) => dropped.push((slot, why)),
            }
        }

        self.origin = Some(root.origin);
        self.root = whole.then_some(root.slot);
        self.rotate = !fell_back;
        Ok(Some(Loaded {
            diamond,
            origin: root.origin,
            root_hash: root.hash,
            healed,
            fell_back,
            dropped,
        }))
    }

    /// Writes `stored` beside where `name` goes and returns the place, ready
    /// to be renamed in.
    fn stage(&self, name: &str, stored: &[u8], durable: bool) -> io::Result<PathBuf> {
        let staged = self.dir.join(format!("{name}.tmp"));
        let mut file = fs::File::create(&staged)?;
        file.write_all(stored)?;
        if durable {
            file.sync_all()?;
        }
        Ok(staged)
    }

    /// Brings what is at rest in line with `diamond`: pending blocks that are
    /// not at rest yet, then the root if it moved, then away with every block
    /// file that is no longer pending. Stopping after any step leaves a
    /// directory that loads.
    pub fn sync(&mut self, diamond: &Diamond, root_hash: Option<Site>) -> io::Result<Synced> {
        let mut synced = Synced::default();
        let pending = diamond.pending();
        for block in &pending {
            if self.clean.contains(&block.slot) {
                continue;
            }
            let name = block_name(block.slot);
            let stored = file::encode(&block_to_bytes(block), Relation::BYTES, BLOCK_GROUP);
            fs::rename(self.stage(&name, &stored, false)?, self.dir.join(&name))?;
            self.at_rest.insert(block.slot);
            self.clean.insert(block.slot);
            synced.blocks_written += 1;
        }

        if self.root != Some(diamond.root()) {
            let root = Root {
                origin: *self.origin.get_or_insert(diamond.root()),
                slot: diamond.root(),
                hash: root_hash,
                screen: diamond.screen().clone(),
            };
            let stored = file::encode(&root.to_bytes(), ROOT_RECORD, ROOT_GROUP);
            let staged = self.stage(ROOT, &stored, true)?;
            if self.rotate {
                match fs::rename(self.dir.join(ROOT), self.dir.join(PREVIOUS)) {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                    _ => {}
                }
            }
            fs::rename(staged, self.dir.join(ROOT))?;
            // The renames are durable once the directory is, where the
            // platform lets a directory be forced.
            if let Ok(dir) = fs::File::open(&self.dir) {
                let _ = dir.sync_all();
            }
            self.root = Some(diamond.root());
            self.rotate = true;
            synced.root_written = true;
        }

        let pending: BTreeSet<Slot> = pending.iter().map(|block| block.slot).collect();
        let gone: Vec<Slot> = self.at_rest.difference(&pending).copied().collect();
        for slot in gone {
            match fs::remove_file(self.dir.join(block_name(slot))) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
            self.at_rest.remove(&slot);
            self.clean.remove(&slot);
            synced.blocks_removed += 1;
        }
        Ok(synced)
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::diamond::Kind};

    /// A directory of its own for one test, removed with it.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("holosol-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.0.join(name)).unwrap()
        }

        fn write(&self, name: &str, bytes: &[u8]) {
            fs::write(self.0.join(name), bytes).unwrap();
        }

        fn load(&self) -> (Store, Result<Option<Loaded>, StoreError>) {
            let mut store = Store::open(&self.0).unwrap();
            let loaded = store.load();
            (store, loaded)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn relation(n: u8) -> Relation {
        Relation {
            kind: Kind::Writes,
            from: Site([n; 32]),
            to: Site([n.wrapping_add(1); 32]),
            weight: n as u64,
        }
    }

    /// Root 11, with 12 and 13 pending on two forks.
    fn forked() -> Diamond {
        let mut diamond = Diamond::new(10);
        diamond.extend(11, 10, vec![relation(1)]).unwrap();
        diamond
            .extend(12, 11, vec![relation(2), relation(3)])
            .unwrap();
        diamond
            .extend(13, 11, (4..60).map(relation).collect())
            .unwrap();
        diamond.precipitate(11).unwrap();
        diamond
    }

    fn slots(diamond: &Diamond) -> Vec<Slot> {
        diamond.pending().iter().map(|block| block.slot).collect()
    }

    #[test]
    fn a_restart_takes_up_where_it_stopped() {
        let dir = Dir::new("restart");
        let mut diamond = forked();
        let (mut store, loaded) = dir.load();
        assert!(loaded.unwrap().is_none());
        let hash = Some(Site([9; 32]));
        assert_eq!(
            store.sync(&diamond, hash).unwrap(),
            Synced {
                blocks_written: 2,
                blocks_removed: 0,
                root_written: true
            }
        );
        // Nothing moved, so nothing is written.
        assert_eq!(store.sync(&diamond, hash).unwrap(), Synced::default());
        assert_eq!(dir.names(), ["block-12.holo", "block-13.holo", "root.holo"]);

        let (mut store, loaded) = dir.load();
        let mut loaded = loaded.unwrap().unwrap();
        assert_eq!(
            (loaded.diamond.root(), loaded.origin, loaded.root_hash),
            (11, 11, hash)
        );
        assert!(!loaded.healed.any() && !loaded.fell_back && loaded.dropped.is_empty());
        assert_eq!(loaded.diamond.screen(), diamond.screen());
        assert_eq!(slots(&loaded.diamond), [12, 13]);
        for tip in [12, 13] {
            assert_eq!(loaded.diamond.screen_at(tip), diamond.screen_at(tip));
        }
        // What was read back whole is not written again.
        assert_eq!(
            store.sync(&loaded.diamond, hash).unwrap(),
            Synced::default()
        );

        // Both go on the same way, and the fork that lost leaves the disk.
        for diamond in [&mut diamond, &mut loaded.diamond] {
            diamond.extend(14, 12, vec![relation(70)]).unwrap();
            diamond.precipitate(12).unwrap();
        }
        assert_eq!(loaded.diamond.screen(), diamond.screen());
        assert_eq!(
            store.sync(&loaded.diamond, None).unwrap(),
            Synced {
                blocks_written: 1,
                blocks_removed: 2,
                root_written: true
            }
        );
        assert_eq!(
            dir.names(),
            ["block-14.holo", "root.holo", "root.prev.holo"]
        );
        let loaded = dir.load().1.unwrap().unwrap();
        assert_eq!(
            (loaded.diamond.root(), loaded.origin, loaded.root_hash),
            (12, 11, None)
        );
        assert_eq!(loaded.diamond.screen(), diamond.screen());
        assert_eq!(slots(&loaded.diamond), [14]);
    }

    #[test]
    fn damage_at_rest_is_healed_and_written_back() {
        let dir = Dir::new("heal");
        let diamond = forked();
        dir.load().0.sync(&diamond, None).unwrap();
        let whole: Vec<Vec<u8>> = dir.names().iter().map(|name| dir.read(name)).collect();

        // A flipped bit in the root, a blank stretch and a flipped bit in a
        // block.
        let mut root = dir.read(ROOT);
        root[7_000] ^= 0x10;
        dir.write(ROOT, &root);
        let mut block = dir.read("block-13.holo");
        block[600..900].fill(0);
        block[5_000] ^= 0x01;
        dir.write("block-13.holo", &block);

        let (mut store, loaded) = dir.load();
        let loaded = loaded.unwrap().unwrap();
        assert_eq!(loaded.healed.corrected, 2);
        assert!(loaded.healed.rings >= 1);
        assert!(!loaded.fell_back && loaded.dropped.is_empty());
        assert_eq!(loaded.diamond.screen(), diamond.screen());
        assert_eq!(loaded.diamond.screen_at(13), diamond.screen_at(13));

        // The next sync writes back what needed repair, and only that.
        assert_eq!(
            store.sync(&loaded.diamond, None).unwrap(),
            Synced {
                blocks_written: 1,
                blocks_removed: 0,
                root_written: true
            }
        );
        let names = dir.names();
        assert_eq!(
            names,
            [
                "block-12.holo",
                "block-13.holo",
                "root.holo",
                "root.prev.holo"
            ]
        );
        assert_eq!(dir.read("block-12.holo"), whole[0]);
        assert_eq!(dir.read("block-13.holo"), whole[1]);
        assert_eq!(dir.read(ROOT), whole[2]);
        assert!(!dir.load().1.unwrap().unwrap().healed.any());
    }

    #[test]
    fn a_pending_block_that_is_lost_is_dropped() {
        let dir = Dir::new("drop");
        let mut diamond = forked();
        diamond.extend(15, 13, vec![relation(80)]).unwrap();
        dir.load().0.sync(&diamond, None).unwrap();

        // 13 is wrecked, so 15 has no parent; a file from below the root is
        // left over from an older run.
        let len = dir.read("block-13.holo").len();
        dir.write("block-13.holo", &vec![0x5a; len]);
        dir.write("block-7.holo", b"stale");

        let (mut store, loaded) = dir.load();
        let loaded = loaded.unwrap().unwrap();
        assert_eq!(slots(&loaded.diamond), [12]);
        assert_eq!(
            loaded.dropped,
            [
                (13, "both copies of the header are lost".to_string()),
                (15, "its parent 13 is not held".to_string()),
            ]
        );
        assert_eq!(loaded.diamond.screen(), diamond.screen());
        assert!(loaded
            .to_string()
            .contains("dropped block 15: its parent 13 is not held"));

        assert_eq!(
            store.sync(&loaded.diamond, None).unwrap(),
            Synced {
                blocks_written: 0,
                blocks_removed: 3,
                root_written: false
            }
        );
        assert_eq!(dir.names(), ["block-12.holo", "root.holo"]);
    }

    #[test]
    fn a_block_must_sum_to_its_boundary() {
        let dir = Dir::new("boundary");
        let diamond = forked();
        dir.load().0.sync(&diamond, None).unwrap();

        // A well-formed file whose relations are not the ones its head sums.
        let pending = diamond.pending();
        let mut bytes = block_to_bytes(&pending[0]);
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        dir.write(
            "block-12.holo",
            &file::encode(&bytes, Relation::BYTES, BLOCK_GROUP),
        );

        let loaded = dir.load().1.unwrap().unwrap();
        assert_eq!(slots(&loaded.diamond), [13]);
        assert_eq!(
            loaded.dropped,
            [(12, "its relations do not sum to its boundary".to_string())]
        );
        // Nor is a block taken back under another slot's name.
        fs::rename(dir.0.join("block-13.holo"), dir.0.join("block-14.holo")).unwrap();
        let loaded = dir.load().1.unwrap().unwrap();
        assert_eq!(loaded.dropped[1], (14, "not a block record".to_string()));
    }

    #[test]
    fn the_root_falls_back_one_generation() {
        let dir = Dir::new("fallback");
        let mut diamond = forked();
        let (mut store, _) = dir.load();
        store.sync(&diamond, None).unwrap();
        let before = diamond.screen().clone();
        diamond.precipitate(13).unwrap();
        store.sync(&diamond, None).unwrap();
        assert_eq!(dir.names(), ["root.holo", "root.prev.holo"]);

        // The newest record is wrecked: the node is back at root 11, and its
        // pending blocks are gone, to be fetched again.
        let len = dir.read(ROOT).len();
        dir.write(ROOT, &vec![0x5a; len]);
        let (mut store, loaded) = dir.load();
        let loaded = loaded.unwrap().unwrap();
        assert!(loaded.fell_back);
        assert_eq!(loaded.diamond.root(), 11);
        assert_eq!(*loaded.diamond.screen(), before);
        assert!(loaded
            .to_string()
            .contains("the newest root record was lost"));

        // Writing the root again does not put the wreck where the good
        // generation is.
        assert!(store.sync(&loaded.diamond, None).unwrap().root_written);
        let previous = dir.read(PREVIOUS);
        assert!(file::decode(&previous).is_ok());
        let loaded = dir.load().1.unwrap().unwrap();
        assert!(!loaded.fell_back && !loaded.healed.any());

        // A crash between the two renames leaves only the previous record.
        fs::remove_file(dir.0.join(ROOT)).unwrap();
        assert!(dir.load().1.unwrap().unwrap().fell_back);

        // With both generations gone the store says so. It does not start
        // over.
        dir.write(PREVIOUS, &vec![0x5a; previous.len()]);
        let lost = dir.load().1.err().unwrap().to_string();
        assert_eq!(
            lost,
            "the root record is lost (root.holo: missing; root.prev.holo: both copies of the \
             header are lost)"
        );
    }
}
