//! Pricing an ordered stream of top-level instructions against an enrollment snapshot.
//! The snapshot used by the RPC observer is supplied by the operator.
use {
    super::ratchet::{surcharge, Ratchet},
    crate::{
        site::Site,
        tx::{ObservedTransaction, Transaction},
        Slot,
    },
    std::{
        collections::{BTreeMap, HashMap},
        fs,
        path::Path,
    },
};

#[derive(Default, Debug)]
pub struct RegisteredPrograms(HashMap<Site, Site>);

#[derive(Debug, PartialEq, Eq)]
pub struct Charge {
    pub program: Site,
    pub destination: Option<Site>,
    pub instructions: u64,
    pub lamports: u64,
    pub chain_lamports: u64,
    pub app_lamports: u64,
}

impl RegisteredPrograms {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
        let pairs: HashMap<String, String> = serde_json::from_slice(&data).map_err(|err| {
            format!(
                "{}: expected a program-to-stake-address object: {err}",
                path.display()
            )
        })?;
        let mut programs = HashMap::with_capacity(pairs.len());
        for (program, destination) in pairs {
            programs.insert(program.parse()?, destination.parse()?);
        }
        Ok(Self(programs))
    }

    /// Every attempted outer call contributes, including calls without a beneficiary.
    pub fn invocations<'a>(
        &'a self,
        tx: &'a Transaction,
        attempted: usize,
    ) -> impl Iterator<Item = (Site, Option<Site>)> + 'a {
        tx.programs(&[])
            .take(attempted)
            .map(|program| (program, self.destination(&program)))
    }

    pub fn assess(
        &self,
        observed: &ObservedTransaction,
        slot: Slot,
        ratchet: &mut Ratchet,
        lamports_per_signature: u64,
    ) -> Result<Vec<Charge>, String> {
        let base = observed.reference_fee_basis_at(lamports_per_signature)?;
        let mut weights = BTreeMap::new();
        let mut total = 0u64;
        for (program, _) in self.invocations(&observed.tx, observed.attempted_instructions) {
            let rate = ratchet.reference(slot, observed.tx.fee_payer(), &[program]);
            let amount = surcharge(base, rate);
            if amount > 0 {
                total = total
                    .checked_add(amount)
                    .ok_or("transaction surcharge overflow")?;
                let (weight, instructions) = weights.entry(program).or_insert((0u64, 0u64));
                *weight += amount;
                *instructions += 1;
            }
        }
        let mut charges = Vec::with_capacity(weights.len());
        for (program, (lamports, instructions)) in weights {
            let destination = self.destination(&program);
            let app_lamports = match destination {
                Some(_) => holosol_registry_interface::proportional_share(
                    total - total / 2,
                    lamports,
                    total,
                ),
                None => 0,
            };
            charges.push(Charge {
                program,
                destination,
                instructions,
                lamports,
                app_lamports,
                chain_lamports: lamports - app_lamports,
            });
        }
        Ok(charges)
    }
}

impl RegisteredPrograms {
    pub fn destination(&self, program: &Site) -> Option<Site> {
        self.0.get(program).copied()
    }

    pub(super) fn from_chain(beneficiaries: HashMap<Site, Site>) -> Self {
        Self(beneficiaries)
    }
}
