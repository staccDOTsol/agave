//! Calibrate the fast quadratic floor against a fee budget on finalized blocks.

use crate::{
    policy::ratchet::{surcharge, Config, Ordinals, Ratchet, MAX_BASIS_POINTS},
    rpc::{call, slot_at},
    site::Site,
    tx::ObservedTransaction,
    Slot,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const HELP: &str = "\
holosol fit --target-bps N [--slots N] [--end-slot SLOT] [--rpc URL]
            [--lamports-per-signature N]

Fits only the fast floor. The budget is N basis points of the total fees
reported by RPC in the replay. Selects the smallest floor giving
the largest surcharge within that budget. The fast cap and free count and
the slow schedule use the same defaults as follow. Slow counts start empty.
Replays 8 slots by default, ending at the latest finalized slot. Each outer
instruction contributes a separately rounded surcharge on its base signature
fee. --lamports-per-signature defaults to 5000. Repeats count. On instruction
failure the count ends at the failing instruction. In the absence of evidence that instructions ran, a failed
transaction contributes zero invocations. CPIs and off-chain simulations
fall outside this replay.";

struct Options {
    rpc: String,
    end: Option<Slot>,
    slots: u64,
    target_bps: u64,
    lamports_per_signature: u64,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut rpc = "https://api.mainnet-beta.solana.com".to_string();
        let mut end = None;
        let mut slots = 8;
        let mut target = None;
        let mut lamports_per_signature = 5_000;
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--rpc" => rpc = value.clone(),
                "--lamports-per-signature" => {
                    lamports_per_signature = value
                        .parse()
                        .map_err(|_| "invalid --lamports-per-signature")?
                }
                "--end-slot" => end = Some(value.parse().map_err(|_| "invalid --end-slot")?),
                "--slots" => slots = value.parse().map_err(|_| "invalid --slots")?,
                "--target-bps" => target = Some(value.parse().map_err(|_| "invalid --target-bps")?),
                _ => return Err(format!("unknown fit option {flag}")),
            }
        }
        let target_bps = target.ok_or("--target-bps is required (see holosol fit help)")?;
        if slots == 0 {
            return Err("--slots must be positive".into());
        }
        Ok(Self {
            rpc,
            end,
            slots,
            target_bps,
            lamports_per_signature,
        })
    }
}

#[derive(Default)]
struct Sample {
    fees: u128,
    transactions: u64,
    invocations: u64,
    transactions_with_calls: u64,
    fees_with_calls: u128,
    calls_by_payer: HashMap<Site, u64>,
    // Keep only instructions that could incur a surcharge. No need to retain
    // their account lists, signatures or the blocks between candidate floors.
    priced: Vec<(Ordinals, u64, Site)>,
}

#[derive(Debug, Default, PartialEq)]
struct Outcome {
    surcharge: u128,
    rated: u64,
}

impl Sample {
    fn observe(
        &mut self,
        slot: Slot,
        block: &Value,
        ratchet: &mut Ratchet,
        config: &Config,
        lamports_per_signature: u64,
    ) -> Result<(), String> {
        let entries = block["transactions"]
            .as_array()
            .ok_or("missing transaction list")?;
        for (index, entry) in entries.iter().enumerate() {
            let observed = ObservedTransaction::from_rpc(entry)
                .map_err(|err| format!("transaction {index}: {err}"))?;
            let basis = observed
                .reference_fee_basis_at(lamports_per_signature)
                .map_err(|err| format!("transaction {index}: {err}"))?;
            self.transactions += 1;
            self.fees += u128::from(observed.fee);
            let payer = observed.tx.fee_payer();
            if observed.attempted_instructions > 0 {
                self.transactions_with_calls += 1;
                self.fees_with_calls += u128::from(observed.fee);
            }
            for program in observed
                .tx
                .programs(&[])
                .take(observed.attempted_instructions)
            {
                self.invocations += 1;
                *self.calls_by_payer.entry(payer).or_default() += 1;
                let ordinals = ratchet.record(slot, payer, &[program]);
                if ordinals.fast > u64::from(config.fast.free_references)
                    || config.slow.basis_points(ordinals.slow) > 0
                {
                    self.priced.push((ordinals, basis, payer));
                }
            }
        }
        Ok(())
    }

    fn price(&self, mut config: Config, fast_floor: u16) -> Outcome {
        config.fast.floor_basis_points = fast_floor;
        let mut outcome = Outcome::default();
        for &(ordinals, fee, _) in &self.priced {
            let rate = ordinals.rate(&config);
            outcome.rated += u64::from(rate > 0);
            outcome.surcharge += u128::from(surcharge(fee, rate));
        }
        outcome
    }

    /// Payers charged at least one lamport, out of payers that made exactly
    /// one, two, or three or more outer invocations in this entire sample.
    fn payer_incidence(&self, config: &Config) -> [(usize, usize); 3] {
        let charged: HashSet<_> = self
            .priced
            .iter()
            .filter(|(ordinals, fee, _)| *fee > 0 && ordinals.rate(config) > 0)
            .map(|(_, _, payer)| payer)
            .collect();
        let mut cohorts = [(0, 0); 3];
        for (payer, calls) in &self.calls_by_payer {
            let cohort = &mut cohorts[(*calls).min(3) as usize - 1];
            cohort.0 += usize::from(charged.contains(payer));
            cohort.1 += 1;
        }
        cohorts
    }

    fn fit(&self, config: Config, target: u64) -> Result<(u16, Outcome, u128), String> {
        let scale = u128::from(MAX_BASIS_POINTS);
        let target = u128::from(target);
        let budget = (self.fees / scale)
            .checked_mul(target)
            .and_then(|whole| whole.checked_add((self.fees % scale) * target / scale))
            .ok_or("target fee budget exceeds the supported lamport range")?;
        let cap = config.fast.cap_basis_points;
        let minimum = self.price(config, 0).surcharge;
        if minimum > budget {
            return Err(format!(
                "the slow schedule alone costs {minimum} lamports, above budget {budget}"
            ));
        }
        let maximum = self.price(config, cap).surcharge;
        if minimum == maximum {
            return Err(format!("the fast floor has no measurable effect on these fees (surcharge {minimum} lamports)"));
        }

        // First find the highest affordable floor, then the lowest floor that
        // attains its total. Capping and per-fee rounding create plateaus.
        let (mut low, mut high) = (0, cap);
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            if self.price(config, mid).surcharge <= budget {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let chosen = self.price(config, low).surcharge;
        high = low;
        low = 0;
        while low < high {
            let mid = low + (high - low) / 2;
            if self.price(config, mid).surcharge < chosen {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok((low, self.price(config, low), budget))
    }
}

fn replay(options: &Options) -> Result<Sample, String> {
    let finalized = slot_at(&options.rpc, "finalized")?;
    let end = options.end.unwrap_or(finalized);
    if end > finalized {
        return Err(format!("end slot {end} exceeds finalized slot {finalized}"));
    }
    let start = end
        .checked_sub(options.slots - 1)
        .ok_or("requested range begins before genesis")?;
    let config = Config::default();
    let mut ratchet = Ratchet::new(config);
    let mut sample = Sample::default();
    let mut previous: Option<(Slot, Site)> = None;
    let mut blocks = 0;
    let mut first = start;
    loop {
        // Stay within the RPC server's getBlocks range limit.
        let last = first.saturating_add(499_999).min(end);
        let list = call(
            &options.rpc,
            "getBlocks",
            json!([first, last, {"commitment": "finalized"}]),
        )
        .map_err(|err| format!("getBlocks {first}..={last}: {err}"))?;
        for slot in list.as_array().ok_or("getBlocks returned no slot list")? {
            let slot = slot.as_u64().ok_or("invalid slot in getBlocks")?;
            if !(first..=last).contains(&slot) || previous.is_some_and(|(s, _)| slot <= s) {
                return Err("getBlocks returned an unsorted or out-of-range slot".into());
            }
            let block = call(
                &options.rpc,
                "getBlock",
                json!([slot, {
                    "commitment": "finalized", "maxSupportedTransactionVersion": 1,
                    "encoding": "base64", "transactionDetails": "full", "rewards": false,
                }]),
            )
            .map_err(|err| format!("getBlock {slot}: {err}"))?;
            let hash: Site = block["blockhash"]
                .as_str()
                .ok_or("missing blockhash")?
                .parse()?;
            let parent_hash: Site = block["previousBlockhash"]
                .as_str()
                .ok_or("missing previous blockhash")?
                .parse()?;
            let parent_slot = block["parentSlot"].as_u64().ok_or("missing parent slot")?;
            if let Some(expected) = previous {
                if (parent_slot, parent_hash) != expected {
                    return Err(format!(
                        "slot {slot} does not link to previous sampled block {}",
                        expected.0
                    ));
                }
            } else if slot != 0 && parent_slot >= start {
                return Err(format!(
                    "getBlocks omitted parent slot {parent_slot} within the requested range"
                ));
            }
            sample
                .observe(
                    slot,
                    &block,
                    &mut ratchet,
                    &config,
                    options.lamports_per_signature,
                )
                .map_err(|err| format!("slot {slot}: {err}"))?;
            previous = Some((slot, hash));
            blocks += 1;
        }
        if last == end {
            break;
        }
        first = last + 1;
    }
    println!("finalized slots {start}..={end}, {blocks} blocks, {} verified transactions, {} attempted outer invocations, {} lamports in observed fees", sample.transactions, sample.invocations, sample.fees);
    println!(
        "{} transactions reached an outer instruction and paid {} lamports in observed fees",
        sample.transactions_with_calls, sample.fees_with_calls
    );
    if blocks == 0 {
        return Err("no finalized blocks in the requested slot range".into());
    }
    Ok(sample)
}

pub fn run(args: &[String]) -> Result<(), String> {
    if matches!(args, [flag] if matches!(flag.as_str(), "help" | "--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let options = Options::parse(args)?;
    let sample = replay(&options)?;
    println!(
        "base signature fee schedule: {} lamports per signature",
        options.lamports_per_signature
    );
    let config = Config::default();
    println!("slow counts start empty at the sample boundary; beneficiary registration affects distribution only");
    println!("fee, execution status, address-table resolutions and finality come from RPC");
    let (floor, outcome, budget) = sample.fit(config, options.target_bps)?;
    println!(
        "fast floor {floor} bp, free {} references, cap {} bp",
        config.fast.free_references, config.fast.cap_basis_points
    );
    println!("{} rated instructions, {} lamports modeled surcharge against a budget of {budget} ({} bp of observed fees)", outcome.rated, outcome.surcharge, options.target_bps);
    let mut fitted = config;
    fitted.fast.floor_basis_points = floor;
    let [one, two, repeat] = sample.payer_incidence(&fitted);
    println!("fee payers with a modeled charge / fee payers by attempted outer calls in sample: one {}/{}, two {}/{}, three or more {}/{}", one.0, one.1, two.0, two.1, repeat.0, repeat.1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_to_budget_with_rounded_fees_and_picks_first_tied_floor() {
        let sample = Sample {
            fees: 1000,
            transactions: 10,
            invocations: 10,
            calls_by_payer: HashMap::from([
                (Site([1; 32]), 3),
                (Site([2; 32]), 1),
                (Site([3; 32]), 2),
            ]),
            priced: vec![
                (Ordinals { fast: 3, slow: 3 }, 100, Site([1; 32])),
                (Ordinals { fast: 4, slow: 1 }, 100, Site([2; 32])),
            ],
            ..Sample::default()
        };
        let (floor, outcome, budget) = sample.fit(Config::default(), 100).unwrap();
        assert_eq!(budget, 10);
        let feasible: Vec<_> = (0..=MAX_BASIS_POINTS)
            .map(|f| (f, sample.price(Config::default(), f).surcharge))
            .filter(|(_, fee)| *fee <= budget)
            .collect();
        let best = feasible.last().unwrap().1;
        assert_eq!(outcome.surcharge, best);
        assert_eq!(
            floor,
            feasible.iter().find(|(_, fee)| *fee == best).unwrap().0
        );
        assert_eq!(sample.fit(Config::default(), 0).unwrap().0, 0);
        // A payer's only call can be the fourth global reference in a slot.
        assert_eq!(
            sample.payer_incidence(&Config::default()),
            [(1, 1), (0, 1), (1, 1)]
        );
    }

    #[test]
    fn reports_when_slow_fees_already_exceed_budget_or_fast_floor_is_unobservable() {
        let sample = Sample {
            fees: 10_000,
            transactions: 1,
            invocations: 1,
            calls_by_payer: HashMap::new(),
            priced: vec![(Ordinals { fast: 0, slow: 17 }, 10_000, Site([1; 32]))],
            ..Sample::default()
        };
        assert!(sample
            .fit(Config::default(), 100)
            .unwrap_err()
            .contains("slow schedule alone costs 578"));
        assert!(sample
            .fit(Config::default(), 900)
            .unwrap_err()
            .contains("no measurable effect"));
    }
}
