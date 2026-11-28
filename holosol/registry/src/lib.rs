//! Registry of optional application beneficiaries. Each assignment is public on chain.
use {
    holosol_registry_interface::{
        exit_slot, Interval, CONSENT_SEED, HEAD_SEED, INTERVAL_LEN, INTERVAL_SEED, WINDOW_SLOTS,
    },
    solana_account_info::AccountInfo,
    solana_clock::Clock,
    solana_cpi::{invoke, invoke_signed},
    solana_program_error::{ProgramError, ProgramResult},
    solana_pubkey::Pubkey,
    solana_rent::Rent,
    solana_sdk_ids::{bpf_loader_upgradeable, loader_v4, stake, system_program},
    solana_system_interface::instruction,
    solana_sysvar::Sysvar,
};

solana_program_entrypoint::entrypoint!(process_instruction);

const HEAD_MAGIC: &[u8; 8] = b"HOLHED01";
const HEAD_LEN: usize = 56;

// An existing loader-v3 or v4 program can opt into a beneficiary by a direct
// instruction signed by its current upgrade authority. Immutable programs may
// use CPI with a consent PDA derived in their own signing domain.
fn authorize(
    registry: &Pubkey,
    target: &AccountInfo,
    authority: &AccountInfo,
    proof: &[AccountInfo],
) -> ProgramResult {
    if !target.executable || !authority.is_signer {
        return Err(ProgramError::MissingRequiredSignature);
    }
    let consent = Pubkey::find_program_address(&[CONSENT_SEED, registry.as_ref()], target.key).0;
    if *authority.key == consent && proof.is_empty() {
        return Ok(());
    }
    let program = target.try_borrow_data()?;
    if target.owner == &bpf_loader_upgradeable::ID {
        let [program_data] = proof else {
            return Err(ProgramError::InvalidAccountData);
        };
        if program.get(..4) != Some(&2u32.to_le_bytes())
            || program.get(4..36) != Some(program_data.key.as_ref())
            || program_data.owner != &bpf_loader_upgradeable::ID
        {
            return Err(ProgramError::InvalidAccountData);
        }
        // UpgradeableLoaderState::ProgramData { slot, upgrade_authority_address: Some(key) }
        let data = program_data.try_borrow_data()?;
        if data.get(..4) == Some(&3u32.to_le_bytes())
            && data.get(12) == Some(&1)
            && data.get(13..45) == Some(authority.key.as_ref())
        {
            return Ok(());
        }
    } else if target.owner == &loader_v4::ID && proof.is_empty() {
        // Finalized v4 programs store their succession link in the authority field.
        if program.get(40..48) == Some(&1u64.to_le_bytes())
            && program.get(8..40) == Some(authority.key.as_ref())
        {
            return Ok(());
        }
    }
    Err(ProgramError::IncorrectAuthority)
}

fn check_destination(
    destination: &AccountInfo,
    withdrawer: &[u8; 32],
    min_epoch: u64,
) -> ProgramResult {
    if destination.owner != &stake::ID {
        return Err(ProgramError::IllegalOwner);
    }
    let data = destination.try_borrow_data()?;
    if !holosol_registry_interface::stake_matches(&data, withdrawer, min_epoch) {
        return Err(ProgramError::InvalidAccountData);
    }
    Ok(())
}

fn check_pda(account: &AccountInfo, seeds: &[&[u8]], program: &Pubkey) -> Result<u8, ProgramError> {
    let (address, bump) = Pubkey::find_program_address(seeds, program);
    if *account.key != address {
        return Err(ProgramError::InvalidSeeds);
    }
    if !account.is_writable {
        return Err(ProgramError::InvalidAccountData);
    }
    Ok(bump)
}

// Handles a pre-funded PDA by topping it up then allocating and assigning it.
fn initialize<'a>(
    program: &Pubkey,
    payer: &AccountInfo<'a>,
    account: &AccountInfo<'a>,
    system: &AccountInfo<'a>,
    seeds_with_bump: &[&[u8]],
    length: usize,
    rent: &Rent,
) -> ProgramResult {
    if account.owner != &system_program::ID || !account.data_is_empty() {
        return Err(ProgramError::AccountAlreadyInitialized);
    }
    let required = rent
        .minimum_balance(length)
        .saturating_sub(account.lamports());
    if required > 0 {
        invoke(
            &instruction::transfer(payer.key, account.key, required),
            &[payer.clone(), account.clone(), system.clone()],
        )?;
    }
    let infos = [account.clone(), system.clone()];
    let signers = [seeds_with_bump];
    invoke_signed(
        &instruction::allocate(account.key, length as u64),
        &infos,
        &signers,
    )?;
    invoke_signed(&instruction::assign(account.key, program), &infos, &signers)
}

#[derive(Debug, Clone, Copy)]
struct Head {
    serial: u64,
    reentry: u64, // 0 while exit has not been scheduled
}

impl Head {
    fn read(
        account: &AccountInfo,
        program: &Pubkey,
        target: &Pubkey,
    ) -> Result<Self, ProgramError> {
        if account.owner != program {
            return Err(ProgramError::IllegalOwner);
        }
        let data = account.try_borrow_data()?;
        if data.len() != HEAD_LEN || &data[..8] != HEAD_MAGIC || &data[8..40] != target.as_ref() {
            return Err(ProgramError::InvalidAccountData);
        }
        Ok(Self {
            serial: u64::from_le_bytes(data[40..48].try_into().unwrap()),
            reentry: u64::from_le_bytes(data[48..56].try_into().unwrap()),
        })
    }

    fn write(self, account: &AccountInfo, target: &Pubkey) -> ProgramResult {
        let mut data = account.try_borrow_mut_data()?;
        if data.len() != HEAD_LEN {
            return Err(ProgramError::InvalidAccountData);
        }
        data[..8].copy_from_slice(HEAD_MAGIC);
        data[8..40].copy_from_slice(target.as_ref());
        data[40..48].copy_from_slice(&self.serial.to_le_bytes());
        data[48..56].copy_from_slice(&self.reentry.to_le_bytes());
        Ok(())
    }

    fn next(self, slot: u64) -> Result<u64, ProgramError> {
        if self.reentry == 0 || slot < self.reentry {
            return Err(ProgramError::AccountAlreadyInitialized);
        }
        self.serial
            .checked_add(1)
            .ok_or(ProgramError::ArithmeticOverflow)
    }
}

pub fn process_instruction(
    program: &Pubkey,
    accounts: &[AccountInfo],
    data: &[u8],
) -> ProgramResult {
    match data {
        [0, parameters @ ..] if parameters.len() == 40 => {
            let [payer, target, authority, head, record, destination, system, proof @ ..] =
                accounts
            else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            if !payer.is_signer || !payer.is_writable {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if system.key != &system_program::ID {
                return Err(ProgramError::IncorrectProgramId);
            }
            authorize(program, target, authority, proof)?;
            let withdrawer = parameters[..32].try_into().unwrap();
            let min_epoch = u64::from_le_bytes(parameters[32..].try_into().unwrap());
            check_destination(destination, &withdrawer, min_epoch)?;
            let now = Clock::get()?.slot;
            let start = now.checked_add(1).ok_or(ProgramError::ArithmeticOverflow)?;
            let rent = Rent::get()?;
            let bump = check_pda(head, &[HEAD_SEED, target.key.as_ref()], program)?;
            let first = head.owner == &system_program::ID;
            let serial = if first {
                0
            } else {
                Head::read(head, program, target.key)?.next(now)?
            };
            let generation = serial.to_le_bytes();
            let bump_record = check_pda(
                record,
                &[INTERVAL_SEED, target.key.as_ref(), &generation],
                program,
            )?;
            if first {
                initialize(
                    program,
                    payer,
                    head,
                    system,
                    &[HEAD_SEED, target.key.as_ref(), &[bump]],
                    HEAD_LEN,
                    &rent,
                )?;
            }
            initialize(
                program,
                payer,
                record,
                system,
                &[
                    INTERVAL_SEED,
                    target.key.as_ref(),
                    &generation,
                    &[bump_record],
                ],
                INTERVAL_LEN,
                &rent,
            )?;
            let interval = Interval {
                target: target.key.to_bytes(),
                serial,
                start,
                exit: 0,
                destination: destination.key.to_bytes(),
                withdrawer,
                min_lockup_epoch: min_epoch,
            };
            record
                .try_borrow_mut_data()?
                .copy_from_slice(&interval.encode());
            Head { serial, reentry: 0 }.write(head, target.key)
        }
        [1] => {
            let [target, authority, head, record, proof @ ..] = accounts else {
                return Err(ProgramError::NotEnoughAccountKeys);
            };
            authorize(program, target, authority, proof)?;
            check_pda(head, &[HEAD_SEED, target.key.as_ref()], program)?;
            let mut current = Head::read(head, program, target.key)?;
            if current.reentry != 0 {
                return Err(ProgramError::InvalidArgument);
            }
            check_pda(
                record,
                &[
                    INTERVAL_SEED,
                    target.key.as_ref(),
                    &current.serial.to_le_bytes(),
                ],
                program,
            )?;
            if record.owner != program {
                return Err(ProgramError::IllegalOwner);
            }
            let mut interval = Interval::decode(&record.try_borrow_data()?)
                .ok_or(ProgramError::InvalidAccountData)?;
            let now = Clock::get()?.slot;
            if interval.serial != current.serial
                || interval.target != target.key.to_bytes()
                || !interval.is_active(now)
                || interval.exit != 0
            {
                return Err(ProgramError::InvalidArgument);
            }
            interval.exit = exit_slot(now).ok_or(ProgramError::ArithmeticOverflow)?;
            current.reentry = interval
                .exit
                .checked_add(WINDOW_SLOTS)
                .ok_or(ProgramError::ArithmeticOverflow)?;
            record
                .try_borrow_mut_data()?
                .copy_from_slice(&interval.encode());
            current.write(head, target.key)
        }
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_stake_constraints_match_the_declared_withdrawer_and_lockup() {
        let key = Pubkey::new_unique();
        let mut balance = 1_000_000_000;
        let withdrawer = [2; 32];
        let mut data = [0; 200];
        data[..4].copy_from_slice(&2u32.to_le_bytes());
        data[44..76].copy_from_slice(&withdrawer);
        data[84..92].copy_from_slice(&11u64.to_le_bytes());
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut balance,
            &mut data,
            &stake::ID,
            false,
            0,
        );
        assert!(check_destination(&info, &withdrawer, 11).is_ok());
        assert!(check_destination(&info, &withdrawer, 12).is_err());
        assert!(check_destination(&info, &[3; 32], 1).is_err());
        info.try_borrow_mut_data().unwrap()[92] = 1;
        assert!(check_destination(&info, &withdrawer, 1).is_err());
        assert!(check_destination(&info, &withdrawer, 0).is_ok());
        info.try_borrow_mut_data().unwrap()[..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(check_destination(&info, &withdrawer, 0).is_err());
    }

    #[test]
    fn self_consent_signer_is_scoped_to_both_programs() {
        let target_key = Pubkey::new_unique();
        let registry = Pubkey::new_unique();
        let (consent, _) =
            Pubkey::find_program_address(&[CONSENT_SEED, registry.as_ref()], &target_key);
        let mut lamports = 0;
        let mut other = 0;
        let target = AccountInfo::new(
            &target_key,
            false,
            false,
            &mut lamports,
            &mut [],
            &system_program::ID,
            true,
            0,
        );
        let mut signer = AccountInfo::new(
            &consent,
            true,
            false,
            &mut other,
            &mut [],
            &system_program::ID,
            false,
            0,
        );
        assert!(authorize(&registry, &target, &signer, &[]).is_ok());
        assert!(authorize(&Pubkey::new_unique(), &target, &signer, &[]).is_err());
        signer.is_signer = false;
        assert!(authorize(&registry, &target, &signer, &[]).is_err());
    }

    #[test]
    fn reentry_boundary_and_overflow() {
        let end = exit_slot(WINDOW_SLOTS * 2 - 1).unwrap();
        assert_eq!(end, WINDOW_SLOTS * 3);
        let head = Head {
            serial: 6,
            reentry: end + WINDOW_SLOTS,
        };
        assert!(head.next(head.reentry - 1).is_err());
        assert_eq!(head.next(head.reentry).unwrap(), 7);
        assert!(Head {
            serial: 0,
            reentry: 0
        }
        .next(u64::MAX)
        .is_err());
        assert!(exit_slot(u64::MAX).is_none());
    }
}
