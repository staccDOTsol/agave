//! Reference fees for attempted top-level program invocations. Counts stay in
//! the execution batch until its transactions have been recorded and committed.

use {
    crate::{
        rent_calculator::check_static_account_rent_state_transition,
        transaction_execution_result::ExecutedTransaction,
    },
    solana_account::{ReadableAccount, WritableAccount},
    solana_nonce_account::{SystemAccountKind, get_system_account_kind},
    solana_pubkey::Pubkey,
    solana_rent::Rent,
    solana_svm_callback::TransactionProcessingCallback,
    solana_svm_transaction::svm_message::SVMMessage,
    solana_transaction_error::{TransactionError, TransactionResult},
    std::collections::{BTreeMap, HashMap},
};

/// One program's cumulative fee in a transaction; zero-lamport receipts still
/// advance its count. The bank routes the fee at settlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramReferenceFee {
    pub program: Pubkey,
    pub calls: u64,
    pub lamports: u64,
}

#[derive(Default)]
pub(crate) struct BatchReferenceFees {
    by_program: HashMap<Pubkey, u64>,
    by_payer_program: HashMap<(Pubkey, Pubkey), u64>,
}

struct ProgramQuote {
    prior_global: u64,
    prior_own: u64,
    calls: u64,
    lamports: u64,
}

impl BatchReferenceFees {
    fn quote(
        &self,
        callbacks: &impl TransactionProcessingCallback,
        payer: &Pubkey,
        programs: impl Iterator<Item = Pubkey>,
        base_fee: u64,
    ) -> TransactionResult<(Vec<ProgramReferenceFee>, u64)> {
        let mut quotes = BTreeMap::new();
        let mut total = 0u64;
        for program in programs {
            let quote = match quotes.entry(program) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let Some((global, own)) = callbacks.reference_fee_counts(&program, payer)
                    else {
                        // Feature activation is constant for this Bank.
                        return Ok((Vec::new(), 0));
                    };
                    entry.insert(ProgramQuote {
                        prior_global: global
                            .saturating_add(*self.by_program.get(&program).unwrap_or(&0)),
                        prior_own: own.saturating_add(
                            *self.by_payer_program.get(&(*payer, program)).unwrap_or(&0),
                        ),
                        calls: 0,
                        lamports: 0,
                    })
                }
            };
            quote.calls += 1;
            let fast = holosol_registry_interface::FAST_SCHEDULE
                .basis_points(quote.prior_global.saturating_add(quote.calls));
            let slow = holosol_registry_interface::SLOW_SCHEDULE
                .basis_points(quote.prior_own.saturating_add(quote.calls));
            let fee = holosol_registry_interface::surcharge(base_fee, fast.max(slow));
            // No payer can cover an aggregate surcharge above u64::MAX.
            total = total
                .checked_add(fee)
                .ok_or(TransactionError::InsufficientFundsForFee)?;
            quote.lamports += fee;
        }
        let receipt = quotes
            .into_iter()
            .map(|(program, quote)| ProgramReferenceFee {
                program,
                calls: quote.calls,
                lamports: quote.lamports,
            })
            .collect();
        Ok((receipt, total))
    }

    /// Called only for included execution results. The caller discards the
    /// batch-local state on cancellation/simulation or failed recording.
    pub(crate) fn charge(
        &mut self,
        callbacks: &impl TransactionProcessingCallback,
        tx: &impl SVMMessage,
        executed: &mut ExecutedTransaction,
        attempted: usize,
        rent: &Rent,
    ) -> TransactionResult<()> {
        let payer = tx.fee_payer();
        let programs = tx
            .program_instructions_iter()
            .take(attempted)
            .map(|(program, _)| *program);
        let (receipt, total) = self.quote(
            callbacks,
            payer,
            programs,
            executed.loaded_transaction.fee_details.transaction_fee(),
        )?;
        if total > 0 {
            let success = executed.was_successful();
            let loaded = &mut executed.loaded_transaction;
            let account = if success {
                &mut loaded.accounts[0].1
            } else {
                &mut loaded.rollback_accounts.fee_payer_mut().1
            };
            let before = account.lamports();
            let after = before
                .checked_sub(total)
                .ok_or(TransactionError::InsufficientFundsForFee)?;
            if matches!(
                get_system_account_kind(account),
                Some(SystemAccountKind::Nonce)
            ) && after < rent.minimum_balance(account.data().len())
            {
                return Err(TransactionError::InsufficientFundsForFee);
            }
            check_static_account_rent_state_transition(
                before,
                after,
                account.data().len(),
                rent,
                0,
            )?;
            // A valid resource-bearing account must retain its data backing.
            if after == 0 && !account.data().is_empty() {
                return Err(TransactionError::InsufficientFundsForFee);
            }
            account.set_lamports(after);
            if success {
                loaded.touched_flags[0] = true;
            }
        }
        for fee in &receipt {
            *self.by_program.entry(fee.program).or_default() += fee.calls;
            *self
                .by_payer_program
                .entry((*payer, fee.program))
                .or_default() += fee.calls;
        }
        executed.reference_fees = receipt;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use {
        crate::{
            account_loader::LoadedTransaction, rollback_accounts::RollbackAccounts,
            transaction_execution_result::TransactionExecutionDetails,
        },
        solana_account::AccountSharedData,
        solana_fee_structure::FeeDetails,
        solana_instruction::Instruction,
        solana_instruction_error::InstructionError,
        solana_message::Message,
        solana_svm_callback::AccountLoadCallback,
        solana_svm_transaction::svm_message::SVMStaticMessage,
        solana_transaction::{Transaction, sanitized::SanitizedTransaction},
    };

    struct Counts(Option<(u64, u64)>);
    impl AccountLoadCallback for Counts {
        fn get_account_shared_data(&self, _: &Pubkey) -> Option<AccountSharedData> {
            None
        }
    }
    impl TransactionProcessingCallback for Counts {
        fn reference_fee_counts(&self, _: &Pubkey, _: &Pubkey) -> Option<(u64, u64)> {
            self.0
        }
    }

    fn message(programs: &[Pubkey]) -> SanitizedTransaction {
        let instructions: Vec<_> = programs
            .iter()
            .map(|program_id| Instruction {
                program_id: *program_id,
                accounts: vec![],
                data: vec![],
            })
            .collect();
        let message = Message::new(&instructions, Some(&Pubkey::new_unique()));
        SanitizedTransaction::from_transaction_for_tests(Transaction::new_unsigned(message))
    }

    fn result(payer: Pubkey, balance: u64, status: TransactionResult<()>) -> ExecutedTransaction {
        let account = AccountSharedData::empty(balance, &Pubkey::default());
        ExecutedTransaction {
            reference_fees: vec![],
            loaded_transaction: LoadedTransaction {
                accounts: vec![(payer, account.clone())],
                touched_flags: Box::new([false]),
                rollback_accounts: RollbackAccounts::FeePayerOnly {
                    fee_payer: (payer, account),
                },
                fee_details: FeeDetails::new_with_resource_fee(5_000, 100_000, 800),
                ..LoadedTransaction::default()
            },
            execution_details: TransactionExecutionDetails {
                status,
                log_messages: None,
                inner_instructions: None,
                return_data: None,
                executed_units: 0,
                accounts_deltas: None,
            },
            programs_modified_by_tx: HashMap::default(),
        }
    }

    #[test]
    fn reference_fees_repeat_and_charge_new_payers_in_batch_order() {
        let program = Pubkey::new_unique();
        let tx = message(&[program; 4]);
        let before = 2_000_000;
        let mut executed = result(*tx.fee_payer(), before, Ok(()));
        let mut batch = BatchReferenceFees::default();
        batch
            .charge(&Counts(None), &tx, &mut executed, 4, &Rent::default())
            .unwrap();
        assert!(executed.reference_fees.is_empty());
        batch
            .charge(
                &Counts(Some((0, 0))),
                &tx,
                &mut executed,
                4,
                &Rent::default(),
            )
            .unwrap();
        assert_eq!(
            executed.reference_fees,
            [ProgramReferenceFee {
                program,
                calls: 4,
                lamports: 125
            }]
        );
        assert_eq!(
            executed.loaded_transaction.accounts[0].1.lamports(),
            before - 125
        );
        assert!(executed.loaded_transaction.touched_flags[0]);
        assert_eq!(executed.fee_details_for_status().resource_fee(), 925);
        assert_eq!(executed.loaded_transaction.fee_details.resource_fee(), 800);

        let second = message(&[program]);
        let mut second_result = result(*second.fee_payer(), before, Ok(()));
        batch
            .charge(
                &Counts(Some((0, 0))),
                &second,
                &mut second_result,
                1,
                &Rent::default(),
            )
            .unwrap();
        assert_eq!(second_result.reference_fees[0].lamports, 125); // fifth global call
    }

    #[test]
    fn reference_fees_charge_only_reached_prefix_on_rollback_and_preserve_counts_on_rejection() {
        let program = Pubkey::new_unique();
        let suffix = Pubkey::new_unique();
        let tx = message(&[program, suffix]);
        let before = 2_000_000;
        let mut executed = result(
            *tx.fee_payer(),
            1,
            Err(TransactionError::InstructionError(
                0,
                InstructionError::Custom(1),
            )),
        );
        let mut batch = BatchReferenceFees::default();
        let counts = Counts(Some((2, 16)));
        assert_eq!(
            batch.charge(&counts, &tx, &mut executed, 1, &Rent::default()),
            Err(TransactionError::InsufficientFundsForFee)
        );
        assert!(batch.by_program.is_empty());
        assert!(executed.reference_fees.is_empty());
        let rollback = &mut executed.loaded_transaction.rollback_accounts;
        rollback.fee_payer_mut().1.set_lamports(before);
        let nonce = Pubkey::new_unique();
        *rollback = RollbackAccounts::SeparateNonceAndFeePayer {
            fee_payer: rollback.fee_payer().clone(),
            nonce: (nonce, AccountSharedData::empty(4321, &Pubkey::default())),
        };
        batch
            .charge(&counts, &tx, &mut executed, 1, &Rent::default())
            .unwrap();
        assert_eq!(
            executed.reference_fees,
            [ProgramReferenceFee {
                program,
                calls: 1,
                lamports: 289
            }]
        );
        assert_eq!(
            executed
                .loaded_transaction
                .rollback_accounts
                .fee_payer()
                .1
                .lamports(),
            before - 289
        );
        assert_eq!(executed.loaded_transaction.accounts[0].1.lamports(), 1);
        assert!(
            matches!(executed.loaded_transaction.rollback_accounts, RollbackAccounts::SeparateNonceAndFeePayer{nonce: (_, ref n),..} if n.lamports()==4321)
        );
        assert!(!batch.by_program.contains_key(&suffix));
    }
}
