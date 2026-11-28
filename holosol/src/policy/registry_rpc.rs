//! Read beneficiary periods from a deployed registry. Registration starts in
//! the slot after enrollment. The registry retains each period permanently,
//! and an exit can only schedule a future end. A finalized snapshot therefore
//! covers earlier finalized slots, provided the deployment honors that ABI.

use {
    super::programs::RegisteredPrograms,
    crate::{rpc::call, site::Site, Slot},
    base64::Engine,
    holosol_registry_interface::{
        head_serial, interval_seeds, Interval, HEAD_SEED, INTERVAL_LEN, INTERVAL_MAGIC,
        WINDOW_SLOTS,
    },
    serde_json::{json, Value},
    solana_address::Address,
    std::collections::{BTreeSet, HashMap},
};

pub struct RegistryHistory {
    through: Slot,
    periods: HashMap<Site, Vec<Interval>>,
}

fn context(result: &Value, minimum: Slot) -> Result<Slot, String> {
    result["context"]["slot"]
        .as_u64()
        .filter(|slot| *slot >= minimum)
        .ok_or_else(|| format!("registry RPC returned no bank context at or above {minimum}"))
}

const BATCH: usize = 100;

fn deployed_slot(rpc: &str, registry: Site, minimum: Slot) -> Result<Slot, String> {
    let program = registry.to_string();
    let account = call(
        rpc,
        "getAccountInfo",
        json!([program, {
            "commitment":"finalized", "encoding":"base64", "minContextSlot":minimum,
            "dataSlice":{"offset":0,"length":0}
        }]),
    )
    .map_err(|err| format!("registry getAccountInfo: {err}"))?;
    let deployed = context(&account, minimum)?;
    if account["value"]["executable"].as_bool() != Some(true) {
        return Err(format!(
            "registry {program} is not an executable program at finalized slot {deployed}"
        ));
    }
    Ok(deployed)
}

fn pda(registry: Site, seeds: &[&[u8]]) -> Result<Site, String> {
    Address::try_find_program_address(seeds, &Address::from(registry.0))
        .map(|(key, _)| Site(key.to_bytes()))
        .ok_or_else(|| "cannot derive registry PDA".into())
}

fn account_bytes(account: &Value, owner: Site, key: Site) -> Result<Vec<u8>, String> {
    if account["owner"].as_str() != Some(owner.to_string().as_str())
        || account["executable"] != false
    {
        return Err(format!(
            "invalid registry account owner or executable flag at {key}"
        ));
    }
    let data = &account["data"];
    if data[1] != "base64" {
        return Err(format!("invalid encoding at registry PDA {key}"));
    }
    base64::engine::general_purpose::STANDARD
        .decode(data[0].as_str().ok_or("missing registry account data")?)
        .map_err(|err| format!("invalid data at registry PDA {key}: {err}"))
}

/// Nodes can expose point reads while disabling account batches and program indexes.
fn read_accounts(
    rpc: &str,
    keys: &[Site],
    minimum: Slot,
    batches: &mut bool,
) -> Result<Vec<(Slot, Value)>, String> {
    let config = json!({"commitment":"finalized","encoding":"base64","minContextSlot":minimum});
    if *batches && keys.len() > 1 {
        let addresses: Vec<_> = keys.iter().map(ToString::to_string).collect();
        match call(rpc, "getMultipleAccounts", json!([addresses, config])) {
            Ok(mut reply) => {
                let slot = context(&reply, minimum)?;
                let values = reply["value"]
                    .as_array_mut()
                    .filter(|v| v.len() == keys.len())
                    .ok_or("registry RPC returned an incorrect number of accounts")?;
                return Ok(values.iter_mut().map(|v| (slot, v.take())).collect());
            }
            Err(crate::rpc::RpcError(-32601 | -32602 | -32010 | 403, _)) => *batches = false,
            Err(err) => return Err(format!("registry getMultipleAccounts: {err}")),
        }
    }
    keys.iter()
        .map(|key| {
            let reply = call(rpc, "getAccountInfo", json!([key.to_string(), config]))
                .map_err(|err| format!("registry getAccountInfo {key}: {err}"))?;
            Ok((
                context(&reply, minimum)?,
                reply
                    .get("value")
                    .ok_or("missing registry RPC value")?
                    .clone(),
            ))
        })
        .collect()
}

fn valid_successor(previous: &Interval, next: &Interval) -> bool {
    previous.exit != 0
        && previous
            .exit
            .checked_add(WINDOW_SLOTS)
            .is_some_and(|earliest| next.start > earliest)
}

impl RegistryHistory {
    /// Query only canonical PDAs for the programs observed in a block. An
    /// interval survives exit and re-entry, so newer finalized accounts can
    /// also resolve earlier blocks. The oldest head read limits coverage.
    pub fn fetch_for(
        rpc: &str,
        registry: Site,
        minimum: Slot,
        targets: &BTreeSet<Site>,
    ) -> Result<Self, String> {
        let deployed = deployed_slot(rpc, registry, minimum)?;
        let mut periods = HashMap::new();
        let mut through = None;
        let mut generations = Vec::new();
        let mut batches = true;
        let targets: Vec<_> = targets.iter().copied().collect();
        for chunk in targets.chunks(BATCH) {
            let heads: Vec<_> = chunk
                .iter()
                .map(|target| pda(registry, &[HEAD_SEED, &target.0]))
                .collect::<Result<_, _>>()?;
            let accounts = read_accounts(rpc, &heads, deployed, &mut batches)?;
            for ((target, key), (slot, account)) in chunk.iter().zip(heads).zip(accounts) {
                through = Some(through.map_or(slot, |old: Slot| old.min(slot)));
                periods.insert(*target, Vec::new());
                if account.is_null() {
                    continue;
                }
                // A transfer may prefund a canonical head before the registry claims it.
                if account["owner"] == Site::default().to_string()
                    && account_bytes(&account, Site::default(), key)?.is_empty()
                {
                    continue;
                }
                let data = account_bytes(&account, registry, key)?;
                let last = head_serial(&data, &target.0)
                    .ok_or_else(|| format!("invalid registry head {key}"))?;
                if last > slot / WINDOW_SLOTS {
                    return Err(format!("impossible registry generation at {key}"));
                }
                generations.push((*target, last, slot));
            }
        }
        let mut records = generations
            .into_iter()
            .flat_map(|(target, last, slot)| (0..=last).map(move |serial| (target, serial, slot)));
        loop {
            let chunk: Vec<_> = records.by_ref().take(BATCH).collect();
            if chunk.is_empty() {
                break;
            }
            // An interval must be read from a bank at least as recent as the
            // head that identified it. This also works with load-balanced RPC.
            let anchor = chunk.iter().map(|r| r.2).max().unwrap();
            let keys = chunk
                .iter()
                .map(|(target, serial, _)| {
                    pda(registry, &interval_seeds(&target.0, &serial.to_le_bytes()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let accounts = read_accounts(rpc, &keys, anchor, &mut batches)?;
            for (((target, serial, head_slot), key), (_, account)) in
                chunk.into_iter().zip(keys).zip(accounts)
            {
                let record = Interval::decode(&account_bytes(&account, registry, key)?)
                    .ok_or_else(|| format!("invalid registry interval {key}"))?;
                if record.target != target.0
                    || record.serial != serial
                    || record.start > head_slot.saturating_add(1)
                {
                    return Err(format!(
                        "registry interval disagrees with its canonical head at {key}"
                    ));
                }
                let history = periods.get_mut(&target).expect("head read above");
                if history
                    .last()
                    .is_some_and(|prev| !valid_successor(prev, &record))
                {
                    return Err(format!("invalid registry cooldown for {target}"));
                }
                history.push(record);
            }
        }
        Ok(Self {
            through: through.unwrap_or(deployed),
            periods,
        })
    }

    pub fn covers(&self, slot: Slot, programs: &BTreeSet<Site>) -> bool {
        slot <= self.through
            && programs
                .iter()
                .all(|program| self.periods.contains_key(program))
    }

    /// Enumerate a complete registry on RPC nodes that offer a program index.
    pub fn fetch(rpc: &str, registry: Site, minimum: Slot) -> Result<Self, String> {
        let program = registry.to_string();
        let deployed = deployed_slot(rpc, registry, minimum)?;
        let result = call(
            rpc,
            "getProgramAccounts",
            json!([program, {
                "commitment":"finalized", "encoding":"base64","minContextSlot":deployed,
                "withContext":true, "filters":[
                    {"dataSize":INTERVAL_LEN},
                    {"memcmp":{"offset":0,"bytes":bs58::encode(INTERVAL_MAGIC).into_string()}}
                ]
            }]),
        )
        .map_err(|err| format!("registry getProgramAccounts: {err}"))?;
        Self::from_response(registry, deployed, &result)
    }

    fn from_response(registry: Site, minimum: Slot, result: &Value) -> Result<Self, String> {
        let through = context(result, minimum)?;
        let values = result["value"]
            .as_array()
            .ok_or("missing registry accounts array")?;
        let mut periods: HashMap<Site, Vec<Interval>> = HashMap::new();
        for value in values {
            let address: Site = value["pubkey"]
                .as_str()
                .ok_or("missing interval PDA")?
                .parse()?;
            let account = &value["account"];
            let bytes = account_bytes(account, registry, address)?;
            let interval = Interval::decode(&bytes)
                .ok_or_else(|| format!("invalid registry interval {address}"))?;
            let serial = interval.serial.to_le_bytes();
            let (expected, _) = Address::try_find_program_address(
                &interval_seeds(&interval.target, &serial),
                &Address::from(registry.0),
            )
            .ok_or("cannot derive registry interval address")?;
            if expected.to_bytes() != address.0 {
                return Err(format!("noncanonical interval PDA {address}"));
            }
            if interval.start > through.saturating_add(1) {
                return Err(format!("invalid effective slots on interval {address}"));
            }
            periods
                .entry(Site(interval.target))
                .or_default()
                .push(interval);
        }
        for (program, intervals) in &mut periods {
            intervals.sort_unstable_by_key(|interval| interval.serial);
            for (serial, interval) in intervals.iter().enumerate() {
                if interval.serial != serial as u64 {
                    return Err(format!(
                        "incomplete or duplicate registry history for {program}"
                    ));
                }
            }
            for pair in intervals.windows(2) {
                if !valid_successor(&pair[0], &pair[1]) {
                    return Err(format!(
                        "overlapping periods or invalid cooldown for {program}"
                    ));
                }
            }
        }
        Ok(Self { through, periods })
    }

    pub fn through(&self) -> Slot {
        self.through
    }

    pub fn at_slot(&self, slot: Slot) -> Result<RegisteredPrograms, String> {
        if slot > self.through {
            return Err(format!(
                "registry snapshot at {} does not cover slot {slot}",
                self.through
            ));
        }
        let beneficiaries = self
            .periods
            .iter()
            .filter_map(|(target, periods)| {
                let next = periods.partition_point(|period| period.start <= slot);
                let period = periods.get(next.checked_sub(1)?)?;
                period
                    .is_active(slot)
                    .then_some((*target, Site(period.destination)))
            })
            .collect();
        Ok(RegisteredPrograms::from_chain(beneficiaries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn period(serial: u64, start: Slot, exit: Slot, destination: u8) -> Interval {
        Interval {
            serial,
            start,
            exit,
            destination: [destination; 32],
            target: [9; 32],
            withdrawer: [10; 32],
            min_lockup_epoch: 1,
        }
    }
    fn account(registry: Site, record: &Interval) -> Value {
        let pda = Address::find_program_address(
            &interval_seeds(&record.target, &record.serial.to_le_bytes()),
            &Address::from(registry.0),
        )
        .0;
        json!({"pubkey":Site(pda.to_bytes()).to_string(),"account":{
            "owner":registry.to_string(), "executable":false,
            "data":[base64::engine::general_purpose::STANDARD.encode(record.encode()),"base64"]}})
    }

    #[test]
    fn finalized_intervals_preserve_prior_destinations_and_exit_windows() {
        let registry = Site([7; 32]);
        let start = WINDOW_SLOTS * 3 + 1;
        let first = period(0, 10, WINDOW_SLOTS * 2, 1);
        let second = period(1, start, 0, 2);
        let reply = json!({"context":{"slot":start}, "value":[account(registry,&second),account(registry,&first)]});
        let history = RegistryHistory::from_response(registry, start - 2, &reply).unwrap();
        let destination = |slot| history.at_slot(slot).unwrap().destination(&Site([9; 32]));
        assert_eq!(destination(9), None);
        assert_eq!(destination(10), Some(Site([1; 32])));
        assert_eq!(destination(first.exit - 1), Some(Site([1; 32])));
        assert_eq!(destination(first.exit), None);
        assert_eq!(destination(start - 1), None);
        assert_eq!(destination(start), Some(Site([2; 32])));
        assert!(history.at_slot(start + 1).is_err());
    }
    #[test]
    fn rejects_stale_banks_missing_periods_and_noncanonical_accounts() {
        let registry = Site([7; 32]);
        let record = period(0, 10, 0, 1);
        let valid = account(registry, &record);
        let reply = |a| json!({"context":{"slot":11}, "value":[a]});
        assert!(RegistryHistory::from_response(registry, 12, &reply(valid.clone())).is_err());
        let mut fake = valid.clone();
        fake["pubkey"] = json!(Site([88; 32]).to_string());
        assert!(RegistryHistory::from_response(registry, 10, &reply(fake)).is_err());
        let mut fake = valid;
        fake["account"]["owner"] = json!(Site([6; 32]).to_string());
        assert!(RegistryHistory::from_response(registry, 10, &reply(fake)).is_err());
        let second = account(registry, &period(1, 10, 0, 2));
        assert!(RegistryHistory::from_response(registry, 10, &reply(second)).is_err());
    }
}
