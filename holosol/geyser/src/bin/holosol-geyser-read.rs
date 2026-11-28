#[path = "holosol-geyser-read/base_state.rs"]
mod base_state;

use {
    base64::{Engine, engine::general_purpose::STANDARD},
    holosol::site::Site,
    holosol_geyser::archive::{self, PackReader, Record},
    serde_json::{Value, json},
    std::{
        env,
        io::{self, Write},
        path::Path,
        process::ExitCode,
    },
};

type Error = Box<dyn std::error::Error>;
const ROOT: &str = "holosol-rooted-archive-v1";
const BASE: &str = "holosol-account-base-v1";
const USAGE: &str = "usage: holosol-geyser-read MANIFEST | verify MANIFEST | audit-base BASE FROZEN_BANKS.jsonl SCRATCH_DIRECTORY | records MANIFEST | transaction MANIFEST INDEX | transaction VOLUME_MANIFEST SLOT INDEX | account PUBKEY BASE [ROOT_OR_VOLUME ...] | reframe CODEC SOURCE_DIRECTORY NEW_DIRECTORY SLOT ... | compact SOURCE_DIRECTORY NEW_VOLUME_DIRECTORY SLOT ... | verify-volume VOLUME_MANIFEST | expand VOLUME_MANIFEST NEW_OUTPUT_DIRECTORY";

fn visit(
    path: &Path,
    value: &Value,
    mut callback: impl FnMut(Record) -> Result<(), Error>,
) -> Result<(), Error> {
    let is_base = value["format"] == BASE;
    if !is_base && value["format"] != ROOT {
        return Err("manifest has no byte archive".into());
    }
    let pack = archive::pack_from_manifest(value)?;
    let mut reader = PackReader::open(path.parent().unwrap_or(Path::new(".")), &pack)?;
    let slot = value["slot"].as_u64().ok_or("missing slot")?;
    let (mut accounts, mut transactions) = (0, 0);
    while let Some(record) = archive::next_record(&mut reader)? {
        match &record {
            Record::Account { slot: source, .. }
                if (is_base && *source <= slot) || (!is_base && *source == slot) =>
            {
                accounts += 1
            }
            Record::Transaction { index, .. } if !is_base && *index == transactions => {
                transactions += 1
            }
            _ => return Err("record disagrees with archive slot or transaction order".into()),
        }
        callback(record)?;
    }
    if is_base {
        if value["records"].as_u64() != Some(accounts) {
            return Err("base record count mismatch".into());
        }
    } else if value["changed_accounts"].as_u64() != Some(accounts)
        || value["transactions"].as_u64() != Some(transactions)
    {
        return Err("root record counts mismatch".into());
    }
    if reader.healed.any() {
        eprintln!("{}", reader.healed);
    }
    Ok(())
}

fn as_json(record: Record) -> Value {
    match record {
        Record::Account {
            slot,
            version,
            key,
            owner,
            balance,
            executable,
            rent_epoch,
            data,
        } => {
            json!({"kind":"account","source_slot":slot,"write_version":version,"pubkey":key.to_string(),"owner":owner.to_string(),"lamports":balance,"executable":executable,"rent_epoch":rent_epoch,"data_base64":STANDARD.encode(data)})
        }
        Record::Transaction { index, wire } => {
            json!({"kind":"transaction","index":index,"wire_base64":STANDARD.encode(wire)})
        }
    }
}

fn manifest(path: &str) -> Result<Value, Error> {
    let (value, healed) = archive::manifest(Path::new(path))?;
    if healed.any() {
        eprintln!("{healed}");
    }
    Ok(value)
}

fn account_at(key: Site, paths: &[String]) -> Result<Value, Error> {
    let mut latest: Option<((u64, u64), Record)> = None;
    let mut parent: Option<(u64, Site)> = None;
    for path in paths {
        let value = manifest(path)?;
        if value["format"] == archive::delta::FORMAT {
            let predecessor = parent.ok_or("account reconstruction requires a startup base")?;
            let (tip, update) = archive::delta::account_after(Path::new(path), key, predecessor)?;
            if let Some(record @ Record::Account { slot, version, .. }) = update {
                latest = Some(((slot, version), record));
            }
            parent = Some(tip);
            continue;
        }
        let slot = value["slot"].as_u64().ok_or("missing slot")?;
        let blockhash: Site = value["blockhash"]
            .as_str()
            .ok_or("missing blockhash")?
            .parse()?;
        if let Some((previous_slot, previous_hash)) = parent {
            if value["format"] != ROOT
                || slot <= previous_slot
                || value["parent_slot"].as_u64() != Some(previous_slot)
                || value["parent_blockhash"].as_str() != Some(&previous_hash.to_string())
            {
                return Err("discontinuous rooted archive sequence".into());
            }
        } else if value["format"] != BASE {
            return Err("account reconstruction requires a startup base".into());
        }
        visit(Path::new(path), &value, |record| {
            if let Record::Account {
                slot,
                version,
                key: found,
                ..
            } = &record
                && *found == key
            {
                let order = (*slot, *version);
                match &latest {
                    Some((old, value)) if *old == order && value != &record => {
                        return Err("conflicting account records at identical write version".into());
                    }
                    Some((old, _)) if *old >= order => (),
                    _ => latest = Some((order, record)),
                }
            }
            Ok(())
        })?;
        parent = Some((slot, blockhash));
    }
    Ok(match latest {
        None | Some((_, Record::Account { balance: 0, .. })) => Value::Null,
        Some((_, record)) => as_json(record),
    })
}

fn read() -> Result<(), Error> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut out = io::stdout().lock();
    match args.as_slice() {
        [cmd, codec, source, destination, slots @ ..] if cmd == "reframe" => {
            let slots = slots
                .iter()
                .map(|s| s.parse())
                .collect::<Result<Vec<u64>, _>>()?;
            archive::delta::reframe(
                Path::new(source),
                &slots,
                Path::new(destination),
                codec.parse()?,
            )?;
        }
        [cmd, source, volume, slots @ ..] if cmd == "compact" => {
            let slots = slots
                .iter()
                .map(|s| s.parse::<u64>())
                .collect::<Result<Vec<_>, _>>()?;
            let sealed = archive::delta::compact(Path::new(source), &slots, Path::new(volume))?;
            writeln!(out, "{}", sealed.display())?;
        }
        [cmd, volume] if cmd == "verify-volume" => {
            let slots = archive::delta::verify(Path::new(volume))?;
            serde_json::to_writer(&mut out, &slots)?;
            writeln!(out)?;
        }
        [cmd, volume, destination] if cmd == "expand" => {
            let slots = archive::delta::expand(Path::new(volume), Path::new(destination))?;
            serde_json::to_writer(&mut out, &slots)?;
            writeln!(out)?;
        }
        [path] => {
            let value = manifest(path)?;
            if !matches!(
                value["format"].as_str(),
                Some("holosol-rooted-observation-v1" | ROOT | BASE)
            ) {
                return Err("unrecognized observation format".into());
            }
            serde_json::to_writer_pretty(&mut out, &value)?;
            writeln!(out)?;
        }
        [cmd, path, witness, scratch] if cmd == "audit-base" => {
            let report =
                base_state::audit(Path::new(path), Path::new(witness), Path::new(scratch))?;
            serde_json::to_writer(&mut out, &report)?;
            writeln!(out)?;
        }
        [cmd, path] if cmd == "verify" => {
            visit(Path::new(path), &manifest(path)?, |_| Ok(()))?;
        }
        [cmd, path] if cmd == "records" => {
            let value = manifest(path)?;
            visit(Path::new(path), &value, |record| {
                serde_json::to_writer(&mut out, &as_json(record))?;
                writeln!(out)?;
                Ok(())
            })?;
        }
        [cmd, volume, slot, index] if cmd == "transaction" => {
            let wire =
                archive::delta::transaction(Path::new(volume), slot.parse()?, index.parse()?)?;
            out.write_all(&wire)?;
        }
        [cmd, path, index] if cmd == "transaction" => {
            let index: u64 = index.parse()?;
            let mut found = None;
            let value = manifest(path)?;
            visit(Path::new(path), &value, |record| {
                if let Record::Transaction {
                    index: position,
                    wire,
                } = record
                    && position == index
                {
                    found = Some(wire);
                }
                Ok(())
            })?;
            out.write_all(&found.ok_or("transaction index absent")?)?;
        }
        [cmd, key, base, roots @ ..] if cmd == "account" => {
            let paths = std::iter::once(base.clone())
                .chain(roots.iter().cloned())
                .collect::<Vec<_>>();
            serde_json::to_writer(&mut out, &account_at(key.parse()?, &paths)?)?;
            writeln!(out)?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match read() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
