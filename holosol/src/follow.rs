//! Follows the blocks a JSON-RPC server reports. A confirmed block can add a
//! speculative screen. Only a block returned at finalized commitment, with
//! both the correct parent slot and parent hash, can advance the durable root.
//! Signatures are verified locally. Block availability, finality, fees and
//! address-table resolutions come from RPC. The follower does not execute SVM.

use {
    crate::{
        diamond::{Diamond, Kind, Pending, Relation},
        policy::{
            blocklist::Blocklist,
            programs::RegisteredPrograms,
            ratchet::{self, Ratchet},
            registry_rpc::RegistryHistory,
        },
        rpc::{call, slot_at},
        site::Site,
        store::Store,
        tx::ObservedTransaction,
        Slot,
    },
    serde_json::{json, Value},
    std::{
        collections::{BTreeSet, HashMap},
        path::PathBuf,
        thread::sleep,
        time::Duration,
    },
};

pub struct Options {
    pub rpc: String,
    pub blocks: u64,
    pub lamports_per_signature: u64,
    pub state: Option<PathBuf>,
    pub blocklist: Option<Blocklist>,
    pub programs: RegisteredPrograms,
    pub registry: Option<Site>,
    pub ratchet: ratchet::Config,
}

#[derive(Debug, Default)]
pub struct Totals {
    /// Newly observed blocks in this run, including confirmed forks.
    pub blocks: u64,
    pub transactions: u64,
    pub signatures: u64,
    /// A malformed block aborts the run before a partial screen is committed.
    pub invalid: u64,
    pub linked: u64,
    pub relations: u64,
    pub would_drop: u64,
    pub rated: u64,
    pub fees: u64,
    pub surcharge: u64,
    pub chain_lamports: u64,
    /// Estimated application shares by the program's registered destination.
    pub app_lamports: HashMap<Site, u64>,
    /// Number of charged instructions per outer program.
    pub rated_programs: HashMap<Site, u64>,
    pub precipitated_blocks: u64,
    pub evicted_blocks: u64,
    /// Contiguous chains of newly observed blocks used for policy estimates.
    pub policy_segments: u64,
}

fn hash_field(block: &Value, field: &str) -> Result<Site, String> {
    block[field]
        .as_str()
        .ok_or_else(|| format!("missing {field}"))?
        .parse()
        .map_err(|err| format!("invalid {field}: {err}"))
}

fn next_slot(rpc: &str, after: Slot, commitment: &str) -> Result<Option<Slot>, String> {
    let start = after.checked_add(1).ok_or("slot overflow")?;
    let slots = call(
        rpc,
        "getBlocksWithLimit",
        json!([start, 1, {"commitment": commitment}]),
    )
    .map_err(|err| format!("getBlocksWithLimit {start} ({commitment}): {err}"))?;
    match slots.as_array().map(Vec::as_slice) {
        Some([]) => Ok(None),
        Some([slot]) if slot.as_u64().is_some_and(|s| s >= start) => Ok(slot.as_u64()),
        _ => Err(format!("invalid getBlocksWithLimit response after {after}")),
    }
}

fn get_block(rpc: &str, slot: Slot, commitment: &str, details: &str) -> Result<Value, String> {
    let result = call(
        rpc,
        "getBlock",
        json!([slot, {
            "encoding": "base64", "transactionDetails": details, "rewards": false,
            "maxSupportedTransactionVersion": 1, "commitment": commitment
        }]),
    );
    // A previously listed confirmed block can disappear before getBlock.
    // Recover the canonical child from the root on the next finalized pass.
    if commitment == "confirmed"
        && matches!(
            result,
            Ok(Value::Null) | Err(crate::rpc::RpcError(-32004 | -32007 | -32009, _))
        )
    {
        return Ok(Value::Null);
    }
    let block = result.map_err(|err| format!("getBlock {slot} ({commitment}): {err}"))?;
    if !block.is_object() {
        return Err(format!("getBlock {slot} ({commitment}) returned no block"));
    }
    Ok(block)
}

fn parent_link(block: &Value, slot: Slot) -> Result<(Slot, Relation), String> {
    let parent = block["parentSlot"]
        .as_u64()
        .filter(|p| *p < slot)
        .ok_or_else(|| format!("invalid parent slot for {slot}"))?;
    Ok((
        parent,
        Relation {
            kind: Kind::Parent,
            from: hash_field(block, "blockhash")?,
            to: hash_field(block, "previousBlockhash")?,
            weight: slot,
        },
    ))
}

fn cached_link(block: &Pending<'_>) -> Option<Relation> {
    block
        .relations
        .first()
        .copied()
        .filter(|rel| rel.kind == Kind::Parent && rel.weight == block.slot)
}

fn observe(
    slot: Slot,
    entries: &[ObservedTransaction],
    link: Relation,
    options: &mut Options,
    ratchet: &mut Ratchet,
    totals: &mut Totals,
) -> Result<Vec<Relation>, String> {
    let mut relations = vec![link];
    if let Some(list) = &mut options.blocklist {
        list.reload();
    }
    for entry in entries {
        let tx = &entry.tx;
        let fee = entry.fee;
        let loaded: Vec<_> = entry
            .loaded_writable
            .iter()
            .chain(&entry.loaded_readonly)
            .copied()
            .collect();
        let id = tx.id();
        let mut relate = |kind, from, to, weight| {
            relations.push(Relation {
                kind,
                from,
                to,
                weight,
            })
        };
        relate(Kind::Pays, tx.fee_payer(), id, fee);
        for signer in tx.signers() {
            relate(Kind::Signs, *signer, id, 0);
        }
        for (i, key) in tx.keys.iter().enumerate() {
            relate(
                if tx.is_writable(i) {
                    Kind::Writes
                } else {
                    Kind::Reads
                },
                id,
                *key,
                0,
            );
        }
        for key in &entry.loaded_writable {
            relate(Kind::Writes, id, *key, 0);
        }
        for key in &entry.loaded_readonly {
            relate(Kind::Reads, id, *key, 0);
        }
        for program in tx.programs(&loaded) {
            relate(Kind::Invokes, id, program, 0);
        }

        totals.transactions += 1;
        totals.signatures += tx.signatures.len() as u64;
        sum_lamports(&mut totals.fees, fee)?;
        if options
            .blocklist
            .as_ref()
            .is_some_and(|l| l.blocks(tx.keys.iter().chain(&loaded)).is_some())
        {
            totals.would_drop += 1;
        }
        let charges =
            options
                .programs
                .assess(entry, slot, ratchet, options.lamports_per_signature)?;
        if charges.iter().any(|charge| charge.lamports > 0) {
            totals.rated += 1;
        }
        for charge in charges.into_iter().filter(|charge| charge.lamports > 0) {
            *totals.rated_programs.entry(charge.program).or_default() += charge.instructions;
            sum_lamports(&mut totals.surcharge, charge.lamports)?;
            sum_lamports(&mut totals.chain_lamports, charge.chain_lamports)?;
            if let Some(destination) = charge.destination {
                sum_lamports(
                    totals.app_lamports.entry(destination).or_default(),
                    charge.app_lamports,
                )?;
            }
        }
    }
    Ok(relations)
}

fn sum_lamports(total: &mut u64, amount: u64) -> Result<(), String> {
    *total = total.checked_add(amount).ok_or("lamport total overflow")?;
    Ok(())
}

fn checkpoint(store: &mut Option<Store>, diamond: &Diamond, root_hash: Site) -> Result<(), String> {
    if let Some(store) = store {
        store
            .sync(diamond, Some(root_hash))
            .map_err(|err| format!("checkpoint: {err}"))?;
    }
    Ok(())
}

pub fn follow(mut options: Options) -> Result<Totals, String> {
    let rpc = options.rpc.clone();
    let mut store = options
        .state
        .as_ref()
        .map(Store::open_writer)
        .transpose()
        .map_err(|err| format!("open state directory: {err}"))?;
    let loaded = store
        .as_mut()
        .map(Store::load)
        .transpose()
        .map_err(|err| err.to_string())?
        .flatten();
    let root = match &loaded {
        Some(loaded) => loaded.diamond.root(),
        None => slot_at(&rpc, "finalized")?,
    };
    let mut root_hash = hash_field(&get_block(&rpc, root, "finalized", "none")?, "blockhash")?;
    let mut diamond = match loaded {
        Some(loaded) => {
            if loaded.root_hash != Some(root_hash) {
                return Err(format!(
                    "saved root {root} hash {:?} differs from finalized RPC block {root_hash}",
                    loaded.root_hash
                ));
            }
            println!("resumed {loaded}");
            loaded.diamond
        }
        None => Diamond::new(root),
    };
    checkpoint(&mut store, &diamond, root_hash)?;
    let mut cursor = diamond.pending().last().map_or(root, |block| block.slot);
    println!("finalized root {root} ({root_hash})");
    let mut ratchet = Ratchet::new(options.ratchet);
    let mut policy_tip = None;
    let mut totals = Totals::default();
    let mut history: Option<RegistryHistory> = None;
    let mut waits = 0;

    while totals.blocks < options.blocks {
        if waits >= 60 {
            return Err(format!("no new connected block after slot {cursor}"));
        }
        waits += 1;
        // First consume the next actual finalized child, including after a
        // restart or missed fork. A numerically lower confirmed slot alone
        // gives no evidence that its block ever finalized.
        let next = match next_slot(&rpc, diamond.root(), "finalized")? {
            Some(slot) => Some((slot, true)),
            None if options.registry.is_none() => {
                next_slot(&rpc, cursor, "confirmed")?.map(|slot| (slot, false))
            }
            None => None,
        };
        let Some((slot, finalized)) = next else {
            sleep(Duration::from_millis(500));
            continue;
        };
        cursor = cursor.max(slot);
        let commitment = if finalized { "finalized" } else { "confirmed" };
        let cached = diamond.pending_block(slot);
        // A cached block already passed the wire/signature checks. Request
        // just the header unless the finalized block is a replacement.
        let details = if cached.is_some() { "none" } else { "full" };
        let mut block = get_block(&rpc, slot, commitment, details)?;
        if block.is_null() {
            continue;
        }
        let (parent, link) = parent_link(&block, slot)?;
        let parent_hash = if parent == diamond.root() {
            Some(root_hash)
        } else {
            diamond
                .pending_block(parent)
                .and_then(|block| cached_link(&block).map(|rel| rel.from))
        };
        if finalized && (parent != diamond.root() || parent_hash != Some(link.to)) {
            return Err(format!("finalized slot {slot} does not extend saved root {} ({root_hash}): parent {parent} ({})", diamond.root(), link.to));
        }
        if parent_hash != Some(link.to) {
            // This confirmed branch raced the RPC enumeration. Its finalized
            // chain will be read from the saved root regardless of the cursor.
            println!(
                "slot {slot}: confirmed parent {parent} ({}) unavailable",
                link.to
            );
            continue;
        }

        let matches = cached
            .as_ref()
            .is_some_and(|b| b.parent == parent && cached_link(b) == Some(link));
        if !matches {
            if cached.is_some() {
                block = get_block(&rpc, slot, commitment, "full")?;
                if parent_link(&block, slot)? != (parent, link) {
                    return Err(format!(
                        "RPC changed block {slot} while fetching its transactions"
                    ));
                }
                totals.evicted_blocks += diamond.discard_branch(slot) as u64;
            }
            // Only carry a policy count across observations on one chain. The
            // checkpoint holds the screen; a new run starts a new estimate.
            if policy_tip != Some((parent, link.to)) {
                ratchet = Ratchet::new(options.ratchet);
                totals.policy_segments += 1;
            }
            let entries = block["transactions"]
                .as_array()
                .ok_or("missing block transactions")?
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    ObservedTransaction::from_rpc(entry)
                        .map_err(|err| format!("slot {slot}, transaction {i}: {err}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(registry) = options.registry {
                let targets: BTreeSet<_> = entries
                    .iter()
                    .flat_map(|entry| entry.tx.programs(&[]).take(entry.attempted_instructions))
                    .collect();
                if history
                    .as_ref()
                    .is_none_or(|snapshot| !snapshot.covers(slot, &targets))
                {
                    history = Some(RegistryHistory::fetch_for(&rpc, registry, slot, &targets)?);
                }
                options.programs = history.as_ref().expect("loaded above").at_slot(slot)?;
            }
            let relations = observe(
                slot,
                &entries,
                link,
                &mut options,
                &mut ratchet,
                &mut totals,
            )?;
            let count = relations.len() as u64;
            diamond
                .extend(slot, parent, relations)
                .map_err(|err| err.to_string())?;
            policy_tip = Some((slot, link.from));
            totals.blocks += 1;
            totals.linked += 1;
            totals.relations += count;
            println!("{commitment} slot {slot} <- {parent}: {count} relations");
        }
        if finalized {
            let report = diamond.precipitate(slot).map_err(|err| err.to_string())?;
            root_hash = link.from;
            totals.precipitated_blocks += report.blocks as u64;
            totals.evicted_blocks += report.evicted_blocks as u64;
        }
        checkpoint(&mut store, &diamond, root_hash)?;
        waits = 0;
    }
    println!(
        "finalized root {}, {} blocks pending, finalized screen {}",
        diamond.root(),
        diamond.pending_blocks(),
        diamond.screen().nonlocal.checksum()
    );
    Ok(totals)
}
