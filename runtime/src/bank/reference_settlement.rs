//! Reference fees are debited during SVM execution. Recipients become spendable
//! at freeze, so user transactions never need to lock a shared payout account.
use {
    super::*,
    agave_feature_set::holosol_reference_fees::{NETWORK_STAKE, REGISTRY},
    holosol_registry_interface::{
        HEAD_SEED, Interval, interval_seeds, proportional_share, stake_matches,
    },
    solana_sdk_ids::{incinerator, stake},
    solana_stake_interface::state::StakeStateV2,
    std::collections::BTreeMap,
};

#[derive(Default)]
pub(super) struct Credits {
    network: u64,
    programs: BTreeMap<Pubkey, u64>,
}

impl Credits {
    fn add(&mut self, receipts: &[solana_svm::reference_fees::ProgramReferenceFee]) {
        // The SVM has already checked this sum against the transaction payer.
        let total: u64 = receipts.iter().map(|r| r.lamports).sum();
        if total == 0 {
            return;
        }
        let app_pool = total - total / 2;
        let mut remaining = total;
        for receipt in receipts {
            let share = proportional_share(app_pool, receipt.lamports, total);
            if share != 0 {
                *self.programs.entry(receipt.program).or_default() += share;
                remaining -= share;
            }
        }
        self.network += remaining;
    }
}

impl Bank {
    pub(super) fn network_stake_provisioned(&self, previously_active: bool) -> bool {
        let Some(account) = self.get_account(&NETWORK_STAKE) else {
            return false;
        };
        Self::reference_stake_ready(&account, &self.rent_collector.rent, previously_active, |voter| {
            self.get_account(voter)
                .is_some_and(|vote| vote.owner() == &solana_sdk_ids::vote::ID)
        })
    }

    pub(crate) fn reference_stake_ready(
        account: &(impl ReadableAccount + solana_account::state_traits::StateMutWincode<StakeStateV2>),
        rent: &Rent,
        previously_active: bool,
        has_vote_account: impl FnOnce(&Pubkey) -> bool,
    ) -> bool {
        let Ok(StakeStateV2::Stake(meta, stake, _)) = account.state() else {
            return false;
        };
        !account.executable() && account.owner() == &stake::ID
            && meta.authorized.withdrawer == incinerator::ID
            && meta.authorized.staker == incinerator::ID
            && (meta.lockup.custodian == Pubkey::default() || meta.lockup.custodian == incinerator::ID)
            // Reconstruct an already-active bank using its authenticated accounting
            // state. Later changes to rent or to the vote account cannot undo activation.
            && (previously_active || (
                stake.delegation.stake > 0
                && stake.delegation.deactivation_epoch == u64::MAX
                && rent.minimum_balance(account.data().len()).max(1)
                    .checked_add(stake.delegation.stake).is_some_and(|required| account.lamports() >= required)
                && has_vote_account(&stake.delegation.voter_pubkey)
            ))
    }

    fn reference_interval(&self, program: &Pubkey) -> Option<Interval> {
        let (head, _) =
            Pubkey::try_find_program_address(&[HEAD_SEED, program.as_ref()], &REGISTRY)?;
        let account = self.get_account(&head)?;
        if account.owner() != &REGISTRY || account.executable() {
            return None;
        }
        let serial = holosol_registry_interface::head_serial(account.data(), &program.to_bytes())?;
        let key = program.to_bytes();
        let serial_le = serial.to_le_bytes();
        let (pda, _) =
            Pubkey::try_find_program_address(&interval_seeds(&key, &serial_le), &REGISTRY)?;
        let account = self.get_account(&pda)?;
        if account.owner() != &REGISTRY || account.executable() {
            return None;
        }
        let interval = Interval::decode(account.data())?;
        (interval.serial == serial && interval.target == key && interval.is_active(self.slot()))
            .then_some(interval)
    }

    pub(super) fn commit_reference_fees(
        &self,
        transactions: &[impl TransactionWithMeta],
        results: &[TransactionProcessingResult],
    ) {
        if !self.requires_program_write_locks() {
            return;
        }
        let mut credits = self.reference_credits.lock().unwrap();
        for (tx, result) in transactions.iter().zip(results) {
            let Ok(ProcessedTransaction::Executed(executed)) = result else {
                continue;
            };
            let receipts = &executed.reference_fees;
            if !receipts.is_empty() {
                let refs: Vec<_> = receipts.iter().map(|r| (r.program, r.calls)).collect();
                self.record_references(tx.fee_payer(), &refs);
                credits.add(receipts);
            }
        }
    }

    pub(super) fn settle_reference_credits(&self) {
        let Credits {
            mut network,
            programs,
        } = std::mem::take(&mut *self.reference_credits.lock().unwrap());
        for (program, amount) in programs {
            let Some(interval) = self.reference_interval(&program) else {
                network += amount;
                continue;
            };
            let destination = Pubkey::new_from_array(interval.destination);
            let Some(account) = self.get_account(&destination).filter(|account| {
                account.owner() == &stake::ID
                    && stake_matches(
                        account.data(),
                        &interval.withdrawer,
                        interval.min_lockup_epoch,
                    )
            }) else {
                network += amount;
                continue;
            };
            if self
                .credit_reference_stake(&destination, account, amount)
                .is_none()
            {
                network += amount;
            }
        }
        if network != 0 {
            // Activation validates this stake account. The feature also makes
            // it a reserved key, so transactions cannot close or redirect it.
            let account = self
                .get_account(&NETWORK_STAKE)
                .expect("active reference fee network stake");
            self.credit_reference_stake(&NETWORK_STAKE, account, network)
                .expect("reserved native stake");
        }
    }

    pub(super) fn credit_reference_stake(
        &self,
        key: &Pubkey,
        mut account: AccountSharedData,
        amount: u64,
    ) -> Option<()> {
        let state: StakeStateV2 = account.state().ok()?;
        let lamports = account.lamports();
        account.checked_add_lamports(amount).ok()?;
        match state {
            StakeStateV2::Stake(meta, mut stake, flags) => {
                let principal = stake.delegation.stake;
                stake.delegation.stake = stake.delegation.stake.checked_add(amount)?;
                account
                    .set_state(&StakeStateV2::Stake(meta, stake, flags))
                    .ok()?;
                if matches!(self.epoch_reward_status, EpochRewardStatus::Active(_)) {
                    self.remember_reward_balance(*key, lamports, principal);
                }
            }
            StakeStateV2::Initialized(_) => (),
            _ => return None,
        }
        self.store_account(key, &account);
        Some(())
    }
}
