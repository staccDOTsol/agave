//! Observes executed Agave banks. Only complete rooted observations reach disk.
pub mod archive;
mod pending_index;

use {
    agave_geyser_plugin_interface::geyser_plugin_interface::{
        GeyserPlugin, GeyserPluginError, ReplicaAccountInfoVersions, ReplicaBlockInfoVersions,
        ReplicaTransactionInfoV5, ReplicaTransactionInfoVersions, Result, SlotStatus,
    },
    archive::{Account, Pack, PackCodec, PackWriter},
    holosol::{
        diamond::{Kind, Relation},
        file,
        screen::{LtHash, account_term},
        site::Site,
    },
    serde_json::{Value, json},
    std::{
        collections::{BTreeMap, HashMap, VecDeque},
        fs,
        io::{self, IoSlice, Seek, SeekFrom, Write},
        path::{Path, PathBuf},
        sync::{Mutex, MutexGuard},
    },
    tempfile::NamedTempFile,
};

type BankKey = (u64, u64); // (slot, process-local bank ID)
type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, PartialEq)]
struct Block {
    parent: u64,
    parent_hash: Site,
    hash: Site,
    transactions: u64,
}

struct Receipt {
    id: Site,
    succeeded: bool,
    term: LtHash,
    edges: u64,
}

impl Receipt {
    fn new(info: &ReplicaTransactionInfoV5) -> std::result::Result<Self, Error> {
        let message = &info.transaction.message;
        let meta = &info.transaction_status_meta;
        let keys = message.static_account_keys();
        let loaded = meta.loaded_addresses;
        let signed = usize::from(message.header().num_required_signatures);
        let signed_writable = signed
            .checked_sub(message.header().num_readonly_signed_accounts.into())
            .ok_or("invalid signed account count")?;
        let static_writable_end = keys
            .len()
            .checked_sub(message.header().num_readonly_unsigned_accounts.into())
            .ok_or("invalid static account count")?;
        let id = Site::of(info.signature.as_ref());
        let mut receipt = Self {
            id,
            succeeded: meta.status.is_ok(),
            term: LtHash::default(),
            edges: 0,
        };
        let mut relate = |kind, from, to, weight| {
            let relation = Relation {
                kind,
                from,
                to,
                weight,
            };
            receipt
                .term
                .mix_in(&holosol::screen::relation_term(&relation));
            receipt.edges += 1;
        };
        let payer = keys.first().ok_or("missing payer")?;
        relate(Kind::Pays, Site(payer.to_bytes()), id, meta.fee);
        for (index, key) in keys.iter().enumerate() {
            let key = Site(key.to_bytes());
            if index < signed {
                relate(Kind::Signs, key, id, 0);
            }
            let writable =
                index < signed_writable || (index >= signed && index < static_writable_end);
            relate(
                if writable { Kind::Writes } else { Kind::Reads },
                id,
                key,
                0,
            );
        }
        for key in &loaded.writable {
            relate(Kind::Writes, id, Site(key.to_bytes()), 0);
        }
        for key in &loaded.readonly {
            relate(Kind::Reads, id, Site(key.to_bytes()), 0);
        }
        let all_keys = solana_message::AccountKeys::new(keys, Some(loaded));
        for instruction in message.instructions() {
            let program = all_keys
                .get(usize::from(instruction.program_id_index))
                .ok_or("missing invoked program")?;
            relate(Kind::Invokes, id, Site(program.to_bytes()), 0);
        }
        Ok(receipt)
    }
}

impl<'a> TryFrom<ReplicaAccountInfoVersions<'a>> for Account<'a> {
    type Error = GeyserPluginError;
    fn try_from(info: ReplicaAccountInfoVersions<'a>) -> Result<Self> {
        macro_rules! fields {
            ($a:expr) => {
                (
                    $a.pubkey,
                    $a.owner,
                    $a.lamports,
                    $a.executable,
                    $a.rent_epoch,
                    $a.write_version,
                    $a.data,
                )
            };
        }
        let (key, owner, balance, executable, rent_epoch, version, data) = match info {
            ReplicaAccountInfoVersions::V0_0_1(a) => fields!(a),
            ReplicaAccountInfoVersions::V0_0_2(a) => fields!(a),
            ReplicaAccountInfoVersions::V0_0_3(a) => fields!(a),
            ReplicaAccountInfoVersions::V0_0_4(a) => fields!(a),
            ReplicaAccountInfoVersions::V0_0_5(_) => {
                return Err(GeyserPluginError::Custom(
                    "Geyser V5 omits rent_epoch required by this archive".into(),
                ));
            }
        };
        let site = |bytes: &[u8]| {
            <[u8; 32]>::try_from(bytes)
                .map(Site)
                .map_err(|_| GeyserPluginError::Custom("invalid account address".into()))
        };
        Ok(Self {
            key: site(key)?,
            owner: site(owner)?,
            balance,
            executable,
            rent_epoch,
            version,
            data,
        })
    }
}

#[derive(Debug, Copy, Clone)]
struct Span {
    start: u64,
    len: u64,
}

const SPOOL_READ_CHUNK: usize = 16 * 1024;
// Keep normal blocks (~1-3 MiB) in RAM to eliminate per-record writev/pread
// syscalls; oversized blocks or replay-pressure spills flush seamlessly to disk.
const IN_MEM_SPOOL_LIMIT: usize = 32 * 1024 * 1024;

impl Span {
    fn copy_to(
        self,
        file: &mut fs::File,
        scratch: &mut [u8; SPOOL_READ_CHUNK],
        writer: &mut impl Write,
    ) -> io::Result<()> {
        #[cfg(not(unix))]
        file.seek(SeekFrom::Start(self.start))?;

        let mut copied = 0;
        while copied < self.len {
            let n = (self.len - copied).min(scratch.len() as u64) as usize;
            #[cfg(unix)]
            std::os::unix::fs::FileExt::read_exact_at(
                file,
                &mut scratch[..n],
                self.start + copied,
            )?;
            #[cfg(not(unix))]
            io::Read::read_exact(file, &mut scratch[..n])?;
            writer.write_all(&scratch[..n])?;
            copied += n as u64;
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
struct BankSpool {
    dir: Option<PathBuf>,
    mem: Vec<u8>,
    file: Option<fs::File>,
    // The file cursor is at this offset until a reader or index spill seeks it.
    append_offset: Option<u64>,
}

impl BankSpool {
    fn spill_file(&mut self) -> io::Result<Option<&mut fs::File>> {
        if self.file.is_none() && !self.mem.is_empty() {
            let dir = self
                .dir
                .as_deref()
                .ok_or_else(|| io::Error::other("missing spool directory"))?;
            let mut file = tempfile::tempfile_in(dir)?;
            file.write_all(&self.mem)?;
            self.mem = Vec::new();
            self.file = Some(file);
        }
        self.append_offset = None;
        Ok(self.file.as_mut())
    }

    #[cfg(test)]
    fn file_for_seeking(&mut self) -> Option<&mut fs::File> {
        self.spill_file().unwrap()
    }

    fn append(&mut self, dir: &Path, head: &[u8], bytes: &[u8]) -> io::Result<Span> {
        self.append_with_limit(dir, head, bytes, IN_MEM_SPOOL_LIMIT)
    }

    fn append_with_limit(
        &mut self,
        dir: &Path,
        head: &[u8],
        bytes: &[u8],
        limit: usize,
    ) -> io::Result<Span> {
        let add = head.len() + bytes.len();
        if self.file.is_none() {
            if self.dir.is_none() {
                self.dir = Some(dir.to_path_buf());
            }
            if self.mem.len().saturating_add(add) <= limit {
                let start = self.mem.len() as u64;
                self.mem.reserve(add);
                self.mem.extend_from_slice(head);
                self.mem.extend_from_slice(bytes);
                return Ok(Span {
                    start,
                    len: add as u64,
                });
            }
            let mut file = tempfile::tempfile_in(dir)?;
            if !self.mem.is_empty() {
                file.write_all(&self.mem)?;
            }
            let end = self.mem.len() as u64;
            self.mem = Vec::new();
            self.file = Some(file);
            self.append_offset = Some(end);
        }
        let file = self.file.as_mut().expect("spool opened");
        let start = match self.append_offset.take() {
            Some(offset) => offset,
            None => file.seek(SeekFrom::End(0))?,
        };
        let mut parts = [IoSlice::new(head), IoSlice::new(bytes)];
        let mut remaining = &mut parts[..];
        IoSlice::advance_slices(&mut remaining, 0);
        while !remaining.is_empty() {
            match file.write_vectored(remaining) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => IoSlice::advance_slices(&mut remaining, n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        let len = add as u64;
        self.append_offset = Some(start + len);
        Ok(Span { start, len })
    }
}

#[derive(Debug)]
struct AccountWrite {
    version: u64,
    native: Site,
    raw: blake3::Hash,
    span: Span,
}

#[derive(Debug)]
struct TransactionWrite {
    receipt: Site,
    success: bool,
    raw: blake3::Hash,
    span: Span,
}

#[derive(Default, Debug)]
struct Pending {
    parent: Option<u64>,
    rooted: bool,
    block: Option<Block>,
    // Write versions order same-bank callbacks but are not stable across replays.
    accounts: BTreeMap<Site, AccountWrite>,
    // Index -> (identity of this receipt, success), independent of callback order.
    receipts: BTreeMap<usize, TransactionWrite>,
    spool: BankSpool,
    spilled: Option<pending_index::SpilledIndex>,
    relations: LtHash,
    edges: u64,
}

impl Pending {
    fn account(
        &mut self,
        dir: &Path,
        slot: u64,
        account: &Account,
    ) -> std::result::Result<(), Error> {
        if self
            .accounts
            .get(&account.key)
            .is_some_and(|old| old.version > account.version)
        {
            return Ok(());
        }
        // Physical write versions vary across executions. Final account values are canonical.
        let head = account.header(slot, 0)?;
        let mut hash = blake3::Hasher::new();
        let raw = hash.update(&head).update(account.data).finalize();
        if let Some(old) = self.accounts.get(&account.key)
            && old.version == account.version
        {
            if old.raw != raw {
                return Err("conflicting writes with the same version".into());
            }
            return Ok(());
        }
        let span = self.spool.append(dir, &head, account.data)?;
        let native = account_term(
            &account.key,
            account.balance,
            account.data,
            account.executable,
            &account.owner,
        )
        .checksum();
        self.accounts.insert(
            account.key,
            AccountWrite {
                version: account.version,
                native,
                raw,
                span,
            },
        );
        Ok(())
    }

    fn receipt(
        &mut self,
        dir: &Path,
        index: usize,
        receipt: Receipt,
        wire: &[u8],
    ) -> std::result::Result<(), Error> {
        let fingerprint = LtHash::of(&[&receipt.id.0, &receipt.term.checksum().0]).checksum();
        let raw = blake3::hash(wire);
        if let Some(old) = self.receipts.get(&index) {
            return if old.receipt == fingerprint
                && old.success == receipt.succeeded
                && old.raw == raw
            {
                Ok(())
            } else {
                Err("conflicting transaction index".into())
            };
        }
        let header = archive::transaction_header(index, wire.len())?;
        let span = self.spool.append(dir, &header, wire)?;
        self.receipts.insert(
            index,
            TransactionWrite {
                receipt: fingerprint,
                success: receipt.succeeded,
                raw,
                span,
            },
        );
        self.relations.mix_in(&receipt.term);
        self.edges += receipt.edges;
        Ok(())
    }

    fn pack(&mut self, dir: &Path, codec: PackCodec) -> io::Result<Pack> {
        let mut writer = PackWriter::with_codec(dir, codec)?;
        if self.spool.file.is_none() {
            let mem = &self.spool.mem;
            for span in self
                .accounts
                .values()
                .map(|r| r.span)
                .chain(self.receipts.values().map(|r| r.span))
            {
                let start = usize::try_from(span.start).map_err(|_| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "spool span out of range")
                })?;
                let end = span
                    .start
                    .checked_add(span.len)
                    .and_then(|end| usize::try_from(end).ok())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "spool span out of range")
                    })?;
                let slice = mem.get(start..end).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "truncated in-memory spool")
                })?;
                writer.write_all(slice)?;
            }
        } else if let Some(file) = self.spool.spill_file()? {
            let mut scratch = [0; SPOOL_READ_CHUNK];
            for span in self
                .accounts
                .values()
                .map(|r| r.span)
                .chain(self.receipts.values().map(|r| r.span))
            {
                span.copy_to(file, &mut scratch, &mut writer)?;
            }
        }
        writer.finish_data(dir)
    }

    fn ready(&self) -> std::result::Result<bool, Error> {
        let Some(block) = &self.block else {
            return Ok(false);
        };
        if let Some(&index) = self.receipts.keys().next_back()
            && index as u64 >= block.transactions
        {
            return Err("transaction index exceeds the block metadata count".into());
        }
        Ok(self.rooted && self.receipts.len() as u64 == block.transactions)
    }

    fn payload(&self, slot: u64) -> Vec<u8> {
        let block = self.block.as_ref().expect("checked in ready");
        let mut accounts = LtHash::default();
        for (address, update) in &self.accounts {
            // Address is present even for a closed account, whose native term is zero.
            accounts.mix_in(&LtHash::of(&[
                b"holosol:account-write:v1",
                &address.0,
                &update.native.0,
            ]));
        }
        let mut order = Vec::with_capacity(self.receipts.len() * 33);
        for update in self.receipts.values() {
            order.extend(update.receipt.0);
            order.push(u8::from(update.success));
        }
        let parent = Relation {
            kind: Kind::Parent,
            from: block.hash,
            to: block.parent_hash,
            weight: slot,
        };
        let mut relations = self.relations.clone();
        relations.mix_in(&holosol::screen::relation_term(&parent));
        json!({
            "format": "holosol-rooted-observation-v1",
            "slot": slot, "blockhash": block.hash.to_string(),
            "parent_slot": block.parent, "parent_blockhash": block.parent_hash.to_string(),
            "transactions": block.transactions,
            "failed_transactions": self.receipts.values().filter(|r| !r.success).count(),
            "transaction_order_checksum": Site::of(&order).to_string(),
            "changed_accounts": self.accounts.len(), "account_writes_checksum": accounts.checksum().to_string(),
            "relations": self.edges + 1, "relations_checksum": relations.checksum().to_string(),
        }).to_string().into_bytes()
    }
}

// An independently committed file per witnessed bank allows gaps during startup
// and downtime. A restart may re-observe a root; a different observation cannot
// overwrite its predecessor or another writer's record.
fn persist_data(dir: &Path, name: &str, payload: &[u8]) -> io::Result<()> {
    let target = dir.join(name);
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(&file::encode(payload, 64, 4))?;
    tmp.as_file().sync_data()?;
    if let Err(error) = tmp.persist_noclobber(&target) {
        if error.error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.error);
        }
        let (old, _) = file::decode(&fs::read(&target)?)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        if old != payload {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("conflicting rooted archive {name}"),
            ));
        }
    }
    Ok(())
}

fn persist(dir: &Path, name: &str, payload: &[u8]) -> io::Result<()> {
    persist_data(dir, name, payload)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[derive(Debug)]
struct StartupStream {
    writer: PackWriter,
    recent: Option<((u64, u64), Option<Site>)>,
    count: u64,
    max_slot: u64,
}

impl StartupStream {
    fn account(&mut self, slot: u64, account: &Account) -> io::Result<()> {
        self.writer
            .write_all(&account.header(slot, account.version)?)?;
        self.writer.write_all(account.data)?;
        // Agave stores Bank::last_blockhash() as the first entry of this sysvar
        // on each block boundary. Snapshot storage scans can report older values.
        if account.key.0 == solana_sdk_ids::sysvar::recent_blockhashes::ID.to_bytes() {
            let order = (slot, account.version);
            #[allow(deprecated)]
            let hash = (account.owner.0 == solana_sdk_ids::sysvar::ID.to_bytes()
                && account.balance > 0)
                .then(|| {
                    wincode::deserialize::<solana_sysvar::recent_blockhashes::RecentBlockhashes>(
                        account.data,
                    )
                    .ok()
                })
                .flatten()
                .and_then(|queue| queue.first().map(|entry| Site(entry.blockhash.to_bytes())));
            match self.recent {
                Some((prior, prior_hash)) if prior == order && hash != prior_hash => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "conflicting snapshot recent blockhash values",
                    ));
                }
                Some((prior, _)) if prior >= order => (),
                _ => self.recent = Some((order, hash)),
            }
        }
        self.count += 1;
        self.max_slot = self.max_slot.max(slot);
        Ok(())
    }

    fn seal(self, dir: &Path) -> io::Result<Base> {
        Ok(Base {
            pack: self.writer.finish(dir)?,
            count: self.count,
            max_slot: self.max_slot,
            recent: self
                .recent
                .and_then(|((slot, _), hash)| hash.map(|h| (slot, h))),
        })
    }
}

#[derive(Debug)]
struct Base {
    pack: Pack,
    recent: Option<(u64, Site)>,
    count: u64,
    max_slot: u64,
}

#[derive(Debug, Default)]
enum Startup {
    #[default]
    Disabled,
    Awaiting(StartupStream),
    Genesis(u64, StartupStream),
    AwaitingBank(Base),
    Bound(u64, Base),
}

#[derive(Default, Debug)]
struct Banks {
    pending: HashMap<BankKey, Pending>,
    retry: VecDeque<(u64, Pending)>,
    startup: Startup,
}

#[derive(Default, Debug)]
struct Plugin {
    output: PathBuf,
    archive_codec: PackCodec,
    skip_snapshot_capture: bool,
    banks: Mutex<Banks>,
}

const MAX_PENDING_BANKS: usize = 512;

impl Banks {
    fn make_index_room(&mut self) -> io::Result<()> {
        if self.pending.len() < MAX_PENDING_BANKS {
            return Ok(());
        }
        let mut resident_count = 0;
        let oldest = self
            .pending
            .iter()
            .filter_map(|(key, bank)| {
                if bank.spilled.is_none() {
                    resident_count += 1;
                    Some(*key)
                } else {
                    None
                }
            })
            .min();
        if resident_count >= MAX_PENDING_BANKS
            && let Some(key) = oldest
        {
            self.pending
                .get_mut(&key)
                .expect("resident bank")
                .spill_index()?;
        }
        Ok(())
    }
}

impl Plugin {
    fn lock(&self) -> Result<MutexGuard<'_, Banks>> {
        self.banks
            .lock()
            .map_err(|_| GeyserPluginError::Custom("bank lock poisoned".into()))
    }

    fn publish(&self, slot: u64, bank: &mut Pending) -> io::Result<()> {
        let pack = bank.pack(&self.output, self.archive_codec)?;
        let summary = bank.payload(slot);
        let mut manifest: Value = serde_json::from_slice(&summary)?;
        manifest["format"] = json!("holosol-rooted-archive-v1");
        manifest["pack_hash"] = json!(pack.hash.to_string());
        manifest["pack_bytes"] = json!(pack.bytes);
        persist_data(&self.output, &format!("rooted-{slot}.holo"), &summary)?;
        persist_data(
            &self.output,
            &format!("archive-{slot}.holo"),
            &serde_json::to_vec(&manifest)?,
        )?;
        // Commit all three newly linked files in one directory sync.
        fs::File::open(&self.output)?.sync_all()?;
        let mut banks = self
            .banks
            .lock()
            .map_err(|_| io::Error::other("bank lock poisoned"))?;
        let block = bank.block.as_ref().expect("checked in ready");
        if let Startup::Bound(start, base) = &banks.startup
            && slot > *start
        {
            // Offline startup replay may not emit block metadata or root events
            // for the immediate child. A subsequent root proves restore completed.
            let captured = base
                .recent
                .filter(|(source, _)| source == start)
                .map(|(_, hash)| hash);
            let hash = if *start == block.parent {
                if captured.is_some_and(|value| value != block.parent_hash) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "snapshot blockhash disagrees with rooted direct child",
                    ));
                }
                block.parent_hash
            } else if let Some(hash) = captured {
                hash
            } else {
                return Ok(());
            };
            let base_manifest = json!({"format": "holosol-account-base-v1", "slot": start,
                "blockhash": hash.to_string(), "records": base.count,
                "pack_hash": base.pack.hash.to_string(), "pack_bytes": base.pack.bytes});
            // Snapshot storage scan order is intentionally parallel and can differ on restart.
            persist(
                &self.output,
                &format!("base-{start}-{}.holo", base.pack.hash),
                &serde_json::to_vec(&base_manifest)?,
            )?;
            banks.startup = Startup::Disabled;
        }
        Ok(())
    }

    fn write(&self, slot: u64, mut bank: Pending) -> Result<()> {
        if let Err(error) = self.publish(slot, &mut bank) {
            if error.kind() == io::ErrorKind::InvalidData {
                return Err(GeyserPluginError::Custom(error.into()));
            }
            let mut banks = self.lock()?;
            if banks.retry.len() < MAX_PENDING_BANKS {
                banks.retry.push_back((slot, bank));
            } else {
                return Err(GeyserPluginError::Custom(
                    format!("slot {slot} missing: retry queue full: {error}").into(),
                ));
            }
            return Err(GeyserPluginError::Custom(error.into()));
        }
        Ok(())
    }

    fn update(
        &self,
        key: BankKey,
        change: impl FnOnce(&mut Pending) -> std::result::Result<(), Error>,
    ) -> Result<()> {
        let mut banks = self.lock()?;
        // A hot reload may start mid-bank. Only a synchronous creation callback
        // proves we have been listening for its entire lifetime.
        let Some(current) = banks.pending.get(&key) else {
            return Ok(());
        };
        if current.spilled.is_some()
            && let Err(error) = banks.make_index_room()
        {
            banks.pending.remove(&key);
            return Err(GeyserPluginError::Custom(error.into()));
        }
        let bank = banks.pending.get_mut(&key).expect("bank present");
        match bank
            .restore_index()
            .map_err(Error::from)
            .and_then(|_| change(bank))
            .and_then(|_| bank.ready())
        {
            Ok(false) => return Ok(()),
            Err(error) => {
                banks.pending.remove(&key);
                return Err(GeyserPluginError::Custom(error));
            }
            Ok(true) => {}
        }
        let bank = banks.pending.remove(&key).expect("bank present");
        drop(banks);
        self.write(key.0, bank)
    }
}

impl GeyserPlugin for Plugin {
    fn name(&self) -> &'static str {
        "holosol"
    }

    fn on_load(&mut self, config_file: &str, reload: bool) -> Result<()> {
        let config: Value =
            serde_json::from_reader(fs::File::open(config_file)?).map_err(|error| {
                GeyserPluginError::ConfigFileReadError {
                    msg: error.to_string(),
                }
            })?;
        let output = config["output_dir"]
            .as_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| GeyserPluginError::ConfigFileReadError {
                msg: "expected output_dir in JSON config".into(),
            })?;
        self.output = Path::new(config_file).with_file_name(output);
        fs::create_dir_all(&self.output)?;
        self.archive_codec =
            match config.get("archive_codec") {
                None => PackCodec::default(),
                Some(value) => value.as_str().unwrap_or("").parse().map_err(|msg: &str| {
                    GeyserPluginError::ConfigFileReadError { msg: msg.into() }
                })?,
            };
        self.skip_snapshot_capture = match config.get("capture_snapshot_accounts") {
            None => false,
            Some(Value::Bool(enabled)) => !enabled,
            _ => {
                return Err(GeyserPluginError::ConfigFileReadError {
                    msg: "capture_snapshot_accounts must be a boolean".into(),
                });
            }
        };
        if !reload && !self.skip_snapshot_capture {
            self.lock()?.startup = Startup::Awaiting(StartupStream {
                writer: PackWriter::with_codec(&self.output, self.archive_codec)?,
                recent: None,
                count: 0,
                max_slot: 0,
            });
        }
        Ok(())
    }

    fn account_data_snapshot_notifications_enabled(&self) -> bool {
        !self.skip_snapshot_capture
    }

    fn transaction_notifications_enabled(&self) -> bool {
        true
    }

    fn notify_bank_creation(&self, slot: u64, parent: Option<u64>, bank_id: u64) -> Result<()> {
        let mut banks = self.lock()?;
        let startup = std::mem::take(&mut banks.startup);
        banks.startup = match startup {
            Startup::AwaitingBank(base) if base.max_slot <= slot => Startup::Bound(slot, base),
            Startup::AwaitingBank(_) => {
                return Err(GeyserPluginError::Custom(
                    "snapshot contains writes newer than restored bank".into(),
                ));
            }
            Startup::Awaiting(stream) if slot == 0 && parent.is_none() && stream.count == 0 => {
                Startup::Genesis(bank_id, stream)
            }
            Startup::Genesis(_, stream) if parent == Some(0) => {
                Startup::Bound(0, stream.seal(&self.output)?)
            }
            Startup::Awaiting(_) => Startup::Disabled,
            other => other,
        };
        if !banks.pending.contains_key(&(slot, bank_id)) {
            banks.make_index_room()?;
        }
        banks
            .pending
            .entry((slot, bank_id))
            .or_insert_with(|| Pending {
                parent,
                ..Pending::default()
            });
        Ok(())
    }

    fn update_account_for_bank(
        &self,
        account: ReplicaAccountInfoVersions,
        slot: u64,
        bank_id: u64,
    ) -> Result<()> {
        let account = match Account::try_from(account) {
            Ok(update) => update,
            Err(err) => {
                let mut banks = self.lock()?;
                banks.pending.remove(&(slot, bank_id));
                if matches!(banks.startup, Startup::Genesis(id, _) if slot == 0 && id == bank_id) {
                    banks.startup = Startup::Disabled;
                }
                return Err(err);
            }
        };
        {
            let mut banks = self.lock()?;
            if let Startup::Genesis(id, stream) = &mut banks.startup
                && slot == 0
                && *id == bank_id
            {
                if let Err(err) = stream.account(slot, &account) {
                    banks.startup = Startup::Disabled;
                    return Err(err.into());
                }
            }
        }
        self.update((slot, bank_id), |bank| {
            bank.account(&self.output, slot, &account)
        })
    }

    fn update_account_from_snapshot(
        &self,
        info: ReplicaAccountInfoVersions,
        slot: u64,
    ) -> Result<()> {
        let mut banks = self.lock()?;
        if let Startup::Awaiting(stream) = &mut banks.startup {
            let result =
                Account::try_from(info).and_then(|update| Ok(stream.account(slot, &update)?));
            if result.is_err() {
                banks.startup = Startup::Disabled;
            }
            return result;
        }
        Ok(())
    }

    fn notify_end_of_startup(&self) -> Result<()> {
        let mut banks = self.lock()?;
        let state = std::mem::take(&mut banks.startup);
        banks.startup = match state {
            Startup::Awaiting(stream) => Startup::AwaitingBank(stream.seal(&self.output)?),
            other => other,
        };
        Ok(())
    }

    fn notify_transaction_for_bank(
        &self,
        tx: ReplicaTransactionInfoVersions,
        slot: u64,
        bank_id: u64,
    ) -> Result<()> {
        let ReplicaTransactionInfoVersions::V0_0_5(info) = tx else {
            self.lock()?.pending.remove(&(slot, bank_id));
            return Err(GeyserPluginError::Custom(
                "expected Agave V5 transaction metadata".into(),
            ));
        };
        self.update((slot, bank_id), |bank| {
            let receipt = Receipt::new(info)?;
            let wire = wincode::serialize(info.transaction)?;
            bank.receipt(&self.output, info.index, receipt, &wire)
        })
    }

    fn notify_block_metadata_for_bank(
        &self,
        info: ReplicaBlockInfoVersions,
        bank_id: u64,
    ) -> Result<()> {
        let ReplicaBlockInfoVersions::V0_0_5(info) = info;
        self.update((info.slot, bank_id), |bank| {
            let block = Block {
                parent: info.parent_slot,
                parent_hash: info.parent_blockhash.parse()?,
                hash: info.blockhash.parse()?,
                transactions: info.executed_transaction_count,
            };
            if bank.parent.is_some_and(|parent| parent != block.parent)
                || bank
                    .block
                    .as_ref()
                    .is_some_and(|previous| previous != &block)
            {
                return Err("inconsistent block metadata".into());
            }
            bank.block = Some(block);
            Ok(())
        })
    }

    fn update_bank_status(
        &self,
        slot: u64,
        parent: Option<u64>,
        status: &SlotStatus,
        bank_id: u64,
    ) -> Result<()> {
        let key = (slot, bank_id);
        match status {
            SlotStatus::Dead(_) => {
                self.lock()?.pending.remove(&key);
            }
            SlotStatus::Rooted => {
                let mut banks = self.lock()?;
                // Root notifications are ordered. An earlier rooted bank can still
                // receive block metadata or transactions from another notifier.
                banks
                    .pending
                    .retain(|k, bank| *k == key || k.0 > slot || bank.rooted);
                let retry = banks.retry.pop_front();
                drop(banks);
                let result = self.update(key, |bank| {
                    if bank.parent.is_some() && bank.parent != parent {
                        return Err("root parent disagrees with bank creation".into());
                    }
                    bank.rooted = true;
                    Ok(())
                });
                if let Some((old_slot, payload)) = retry {
                    self.write(old_slot, payload)?;
                }
                result?;
            }
            _ => {}
        }
        Ok(())
    }
}

// The constructor uses the Rust ABI required by this checkout's Geyser host.
#[unsafe(no_mangle)]
pub fn _create_plugin() -> *mut dyn GeyserPlugin {
    Box::into_raw(Box::<Plugin>::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spool_appends_after_seeks_and_reports_truncated_records() {
        let dir = tempfile::tempdir().unwrap();
        let mut spool = BankSpool::default();
        let data = vec![7; 2 * SPOOL_READ_CHUNK + 31];
        let first = spool.append(dir.path(), b"header", &data).unwrap();
        let second = spool.append(dir.path(), b"closed", b"").unwrap();
        let file = spool.file_for_seeking().unwrap();
        file.seek(SeekFrom::Start(3)).unwrap();
        let third = spool.append(dir.path(), b"", b"tail").unwrap();
        assert_eq!(second.start, first.start + first.len);
        assert_eq!(third.start, second.start + second.len);
        let mut scratch = [0; SPOOL_READ_CHUNK];
        let mut output = Vec::new();
        let file = spool.file_for_seeking().unwrap();
        for span in [third, second, first] {
            span.copy_to(file, &mut scratch, &mut output).unwrap();
        }
        assert_eq!(output, [b"tailclosedheader".as_slice(), &data].concat());
        file.set_len(third.start + 1).unwrap();
        let error = third.copy_to(file, &mut scratch, &mut output).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn recovery_can_skip_the_snapshot_stream() {
        let work = tempfile::tempdir().unwrap();
        let config = work.path().join("config.json");
        let mut plugin = Plugin::default();
        fs::write(
            &config,
            r#"{"output_dir":"deltas","capture_snapshot_accounts":false}"#,
        )
        .unwrap();
        plugin.on_load(config.to_str().unwrap(), false).unwrap();
        assert!(!plugin.account_data_snapshot_notifications_enabled());
        assert!(matches!(plugin.lock().unwrap().startup, Startup::Disabled));
        assert!(plugin.account_data_notifications_enabled());
        assert!(plugin.transaction_notifications_enabled());

        let mut plugin = Plugin::default();
        fs::write(&config, r#"{"output_dir":"base"}"#).unwrap();
        plugin.on_load(config.to_str().unwrap(), false).unwrap();
        assert!(plugin.account_data_snapshot_notifications_enabled());
        assert!(matches!(
            plugin.lock().unwrap().startup,
            Startup::Awaiting(_)
        ));
    }

    #[test]
    fn unknown_archive_codecs_are_reported_at_load() {
        let work = tempfile::tempdir().unwrap();
        let config = work.path().join("config.json");
        for invalid in [json!(null), json!(42), json!("e8-other")] {
            fs::write(
                &config,
                json!({"output_dir":"out","archive_codec":invalid}).to_string(),
            )
            .unwrap();
            let error = Plugin::default()
                .on_load(config.to_str().unwrap(), false)
                .unwrap_err();
            assert!(error.to_string().contains("archive codec must be"));
        }
    }

    #[test]
    fn persistence_errors_retry_on_the_next_root() {
        let work = tempfile::tempdir().unwrap();
        let output = work.path().join("missing");
        let plugin = Plugin {
            output: output.clone(),
            ..Plugin::default()
        };
        let bank = Pending {
            rooted: true,
            block: Some(Block {
                parent: 5,
                parent_hash: Site([1; 32]),
                hash: Site([2; 32]),
                transactions: 0,
            }),
            ..Pending::default()
        };
        let payload = bank.payload(7);
        assert!(plugin.write(7, bank).is_err());
        fs::create_dir(&output).unwrap();
        plugin
            .update_bank_status(9, Some(7), &SlotStatus::Rooted, 2)
            .unwrap();
        let stored = fs::read(output.join("rooted-7.holo")).unwrap();
        assert_eq!(file::decode(&stored).unwrap().0, payload);
        assert!(plugin.lock().unwrap().retry.is_empty());
    }

    #[test]
    fn replay_pressure_preserves_account_versions_and_transaction_indexes() {
        fn receipt() -> Receipt {
            Receipt {
                id: Site([1; 32]),
                succeeded: true,
                term: LtHash::default(),
                edges: 1,
            }
        }

        fn account<'a>(version: u64, data: &'a [u8]) -> Account<'a> {
            Account {
                key: Site([3; 32]),
                owner: Site([4; 32]),
                balance: 17,
                executable: false,
                rent_epoch: 5,
                version,
                data,
            }
        }

        let work = tempfile::tempdir().unwrap();
        let mut archives = Vec::new();
        for pressure in [false, true] {
            let output = work
                .path()
                .join(if pressure { "pressured" } else { "control" });
            fs::create_dir(&output).unwrap();
            let plugin = Plugin {
                output: output.clone(),
                ..Plugin::default()
            };
            plugin.notify_bank_creation(1, Some(0), 1).unwrap();
            plugin
                .update((1, 1), |bank| {
                    bank.account(&output, 1, &account(2, b"final account"))?;
                    bank.receipt(&output, 0, receipt(), b"transaction")?;
                    bank.block = Some(Block {
                        parent: 0,
                        parent_hash: Site([1; 32]),
                        hash: Site([2; 32]),
                        transactions: 2,
                    });
                    Ok(())
                })
                .unwrap();
            if pressure {
                for slot in 2..=MAX_PENDING_BANKS as u64 + 2 {
                    plugin
                        .notify_bank_creation(slot, Some(slot - 1), slot)
                        .unwrap();
                }
                let banks = plugin.lock().unwrap();
                assert!(banks.pending[&(1, 1)].spilled.is_some());
                assert_eq!(
                    banks
                        .pending
                        .values()
                        .filter(|bank| bank.spilled.is_none())
                        .count(),
                    MAX_PENDING_BANKS
                );
            }

            // Late duplicate callbacks must obey the same conflict/version rules as
            // the in-memory path, and an additional raw record must append normally.
            plugin
                .update((1, 1), |bank| {
                    bank.account(&output, 1, &account(1, b"stale account"))?;
                    bank.receipt(&output, 0, receipt(), b"transaction")
                })
                .unwrap();
            plugin
                .update_bank_status(1, Some(0), &SlotStatus::Rooted, 1)
                .unwrap();
            plugin
                .update((1, 1), |bank| {
                    bank.receipt(&output, 1, receipt(), b"second transaction")
                })
                .unwrap();
            archives.push(fs::read(output.join("archive-1.holo")).unwrap());
        }
        assert_eq!(archives[0], archives[1]);
    }

    #[test]
    fn delayed_root_is_retained_until_its_last_callback() {
        let work = tempfile::tempdir().unwrap();
        let plugin = Plugin {
            output: work.path().to_path_buf(),
            ..Plugin::default()
        };
        plugin.notify_bank_creation(7, Some(4), 71).unwrap();
        plugin
            .update_bank_status(7, Some(4), &SlotStatus::Rooted, 71)
            .unwrap();
        let late = 8 + MAX_PENDING_BANKS as u64;
        plugin
            .update_bank_status(late, Some(late - 1), &SlotStatus::Rooted, 500)
            .unwrap();
        assert!(plugin.lock().unwrap().pending.contains_key(&(7, 71)));
        assert_eq!(fs::read_dir(work.path()).unwrap().count(), 0);
        plugin
            .update((7, 71), |bank| {
                bank.block = Some(Block {
                    parent: 4,
                    parent_hash: Site([1; 32]),
                    hash: Site([2; 32]),
                    transactions: 0,
                });
                Ok(())
            })
            .unwrap();
        assert!(work.path().join("archive-7.holo").exists());
    }

    #[test]
    fn bank_spool_spills_past_memory_limit_and_matches_in_memory_pack() {
        let dir = tempfile::tempdir().unwrap();
        let mut spool = BankSpool::default();
        let first = spool.append_with_limit(dir.path(), b"h1:", b"alpha", 16).unwrap();
        assert!(spool.file.is_none());
        assert_eq!(spool.mem, b"h1:alpha");
        let second = spool
            .append_with_limit(dir.path(), b"h2:", b"beta-overflows-limit", 16)
            .unwrap();
        assert!(spool.file.is_some());
        assert!(spool.mem.is_empty());
        assert_eq!(spool.mem.capacity(), 0);
        let third = spool.append_with_limit(dir.path(), b"h3:", b"gamma", 16).unwrap();
        assert_eq!(second.start, first.start + first.len);
        assert_eq!(third.start, second.start + second.len);
        let mut scratch = [0; SPOOL_READ_CHUNK];
        let mut recovered = Vec::new();
        let file = spool.file_for_seeking().unwrap();
        for span in [first, second, third] {
            span.copy_to(file, &mut scratch, &mut recovered).unwrap();
        }
        assert_eq!(recovered, b"h1:alphah2:beta-overflows-limith3:gamma");
    }
}
