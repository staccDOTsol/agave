//! Shares priced at reserve / supply.
//!
//! solana-program/token-wrap#694 prices wrap and unwrap at the escrow /
//! wrapped supply rate, so value sent to the escrow, and the backing of burned
//! shares, accrues pro rata to the remaining holders instead of being stranded.
//! The same integer conversion apportions the application pool among programs
//! by their contributions to a transaction. Stake recipients receive lamports.
//!
//! Rounding always favors the remaining holders, so reserve per share never
//! falls. While reserve equals supply, both directions are exactly 1:1.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateVault {
    pub reserve: u64,
    pub supply: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum VaultError {
    /// The amount converts to zero, or overflows.
    Arithmetic,
    /// More shares than exist.
    Insufficient,
}

/// Converts `amount` at `numerator / denominator`, rounding down.
fn convert(amount: u64, numerator: u64, denominator: u64) -> Result<u64, VaultError> {
    u128::from(amount)
        .checked_mul(numerator.into())
        .and_then(|product| product.checked_div(denominator.into()))
        .and_then(|converted| u64::try_from(converted).ok())
        .filter(|converted| *converted != 0)
        .ok_or(VaultError::Arithmetic)
}

impl RateVault {
    /// Adds `amount` to the reserve and returns the shares minted for it.
    pub fn wrap(&mut self, amount: u64) -> Result<u64, VaultError> {
        let shares = match self.supply {
            0 if amount != 0 => amount,
            _ => convert(amount, self.supply, self.reserve)?,
        };
        let reserve = self
            .reserve
            .checked_add(amount)
            .ok_or(VaultError::Arithmetic)?;
        let supply = self
            .supply
            .checked_add(shares)
            .ok_or(VaultError::Arithmetic)?;
        (self.reserve, self.supply) = (reserve, supply);
        Ok(shares)
    }

    /// Burns `shares` and returns what the reserve pays for them.
    pub fn unwrap(&mut self, shares: u64) -> Result<u64, VaultError> {
        if shares > self.supply {
            return Err(VaultError::Insufficient);
        }
        let amount = convert(shares, self.reserve, self.supply)?;
        self.reserve -= amount;
        self.supply -= shares;
        Ok(amount)
    }

    /// Adds to the reserve without minting: every share is now worth more.
    pub fn donate(&mut self, amount: u64) -> Result<(), VaultError> {
        self.reserve = self
            .reserve
            .checked_add(amount)
            .ok_or(VaultError::Arithmetic)?;
        Ok(())
    }

    /// Burns shares without paying: the same, from the other side.
    pub fn burn(&mut self, shares: u64) -> Result<(), VaultError> {
        self.supply = self
            .supply
            .checked_sub(shares)
            .ok_or(VaultError::Insufficient)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_to_one_until_something_is_donated_or_burned() {
        let mut vault = RateVault::default();
        assert_eq!(vault.wrap(100_000), Ok(100_000));
        assert_eq!(vault.wrap(500), Ok(500));
        assert_eq!(vault.unwrap(500), Ok(500));
        assert_eq!(
            vault,
            RateVault {
                reserve: 100_000,
                supply: 100_000
            }
        );
        assert_eq!(vault.wrap(0), Err(VaultError::Arithmetic));
        assert_eq!(RateVault::default().wrap(0), Err(VaultError::Arithmetic));
    }

    #[test]
    fn unwrap_pays_at_reserve_per_supply() {
        // The case tested in token-wrap#694: 500 * 150_001 / 100_000, rounded down.
        let mut vault = RateVault {
            reserve: 150_001,
            supply: 100_000,
        };
        assert_eq!(vault.unwrap(500), Ok(750));
        assert_eq!(
            vault,
            RateVault {
                reserve: 149_251,
                supply: 99_500
            }
        );
        assert_eq!(vault.unwrap(99_501), Err(VaultError::Insufficient));
    }

    #[test]
    fn wrap_mints_at_supply_per_reserve() {
        let mut vault = RateVault {
            reserve: 150_000,
            supply: 100_000,
        };
        assert_eq!(vault.wrap(1_000), Ok(666));
        // Too little to mint one share is refused, not taken.
        assert_eq!(vault.wrap(1), Err(VaultError::Arithmetic));
    }

    #[test]
    fn reserve_per_share_never_falls() {
        let mut vault = RateVault::default();
        vault.wrap(1_000_003).unwrap();
        let mut rate = (vault.reserve as u128, vault.supply as u128);
        let mut check = |vault: &RateVault| {
            let now = (vault.reserve as u128, vault.supply as u128);
            assert!(now.0 * rate.1 >= rate.0 * now.1, "{rate:?} -> {now:?}");
            rate = now;
        };
        for step in 1..500u64 {
            match step % 4 {
                0 => vault.donate(step * 7).unwrap(),
                1 => drop(vault.wrap(step * 13 + 1)),
                2 => drop(vault.unwrap(step * 3 + 1)),
                _ => vault.burn(step).unwrap(),
            }
            check(&vault);
        }
        // The last holder out takes the whole reserve.
        let (reserve, supply) = (vault.reserve, vault.supply);
        assert_eq!(vault.unwrap(supply), Ok(reserve));
        assert_eq!(vault, RateVault::default());
    }
}
