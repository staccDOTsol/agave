//! The reference ratchet: repetition against the same state costs more.
//!
//! solana-program/token-2022#1508 prices the k-th transfer of a mint. At the
//! validator layer a reference is one attempted outer invocation of a program. The subject is that program and the actor is the fee payer.
//!
//! Each instruction pays the larger of two rates. Charges accumulate across
//! all attempted outer invocations in the transaction.
//!
//! - fast, per slot: the n-th reference to a subject in a slot, whoever made
//!   it, is rated `floor * n^2` basis points after `free` free ones. The
//!   EIP-8429 protocol revision (68c1fd6) removes the per-wallet fast gate.
//!   A new payer invoking a busy program can therefore incur a charge.
//! - slow, per window: an actor's m-th reference to a subject in a window is
//!   rated `floor * m^2` basis points after `free` free ones.
//!
//! The rate is used two ways. A leader can apply it today, alone, by sinking
//! the transaction's priority ([`effective_priority`]). As a consensus rule,
//! which needs stake behind it (see `activation`), it is a surcharge on the
//! fee ([`surcharge`]) that settles into stake.

use {
    crate::{site::Site, Slot},
    std::collections::HashMap,
};

pub use holosol_registry_interface::{surcharge, Schedule, MAX_BASIS_POINTS};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub fast: Schedule,
    pub slow: Schedule,
    pub slow_window_slots: u64,
}

impl Default for Config {
    /// Match the native validator schedule. A replay fit can vary the fast floor.
    fn default() -> Self {
        Self {
            fast: holosol_registry_interface::FAST_SCHEDULE,
            slow: holosol_registry_interface::SLOW_SCHEDULE,
            slow_window_slots: holosol_registry_interface::WINDOW_SLOTS,
        }
    }
}

pub struct Ratchet {
    config: Config,
    slot: Slot,
    /// References to each subject in `slot`.
    in_slot: HashMap<Site, u64>,
    /// (window, references in it) for each (actor, subject).
    in_window: HashMap<(Site, Site), (u64, u64)>,
}

/// Largest applicable ordinals among this reference's subjects. Both
/// schedules are monotone, so these two counts suffice to price any floor.
#[derive(Default, Debug, Copy, Clone)]
pub(crate) struct Ordinals {
    pub fast: u64,
    pub slow: u64,
}

impl Ordinals {
    pub fn rate(self, config: &Config) -> u16 {
        config
            .fast
            .basis_points(self.fast)
            .max(config.slow.basis_points(self.slow))
    }
}

impl Ratchet {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            slot: 0,
            in_slot: HashMap::new(),
            in_window: HashMap::new(),
        }
    }

    /// Counts one reference by `actor` to `subjects` in `slot`,
    /// and returns its rate in basis points.
    pub fn reference(&mut self, slot: Slot, actor: Site, subjects: &[Site]) -> u16 {
        self.record(slot, actor, subjects).rate(&self.config)
    }

    /// Advance counters once. Calibration re-prices these same ordinals.
    pub(crate) fn record(&mut self, slot: Slot, actor: Site, subjects: &[Site]) -> Ordinals {
        let window = slot / self.config.slow_window_slots.max(1);
        if slot != self.slot {
            if window != self.slot / self.config.slow_window_slots.max(1) {
                self.in_window.retain(|_, (seen, _)| *seen == window);
            }
            self.slot = slot;
            self.in_slot.clear();
        }
        let mut ordinals = Ordinals::default();
        for subject in subjects {
            let n = self.in_slot.entry(*subject).or_default();
            *n += 1;
            ordinals.fast = ordinals.fast.max(*n);

            let (seen, m) = self.in_window.entry((actor, *subject)).or_default();
            if *seen != window {
                (*seen, *m) = (window, 0);
            }
            *m += 1;
            ordinals.slow = ordinals.slow.max(*m);
        }
        ordinals
    }
}

/// Leader-local use: the priority a transaction is scheduled at. At the cap it
/// is zero, which under contention is exclusion from this leader's block.
pub fn effective_priority(priority: u64, basis_points: u16) -> u64 {
    let keep = u128::from(MAX_BASIS_POINTS - basis_points.min(MAX_BASIS_POINTS));
    (u128::from(priority) * keep / u128::from(MAX_BASIS_POINTS)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(floor: u16, cap: u16, free: u16) -> Schedule {
        Schedule {
            floor_basis_points: floor,
            cap_basis_points: cap,
            free_references: free,
        }
    }

    #[test]
    fn schedule_is_quadratic_with_free_first_and_cap() {
        // The values tested in token-2022#1508.
        let s = schedule(10, 10_000, 1);
        assert_eq!(s.basis_points(1), 0);
        assert_eq!(s.basis_points(2), 40);
        assert_eq!(s.basis_points(3), 90);
        assert_eq!(s.basis_points(10), 1_000);
        assert_eq!(s.basis_points(31), 9_610);
        assert_eq!(s.basis_points(32), 10_000);
        assert_eq!(s.basis_points(u64::MAX), 10_000);
        let capped = schedule(10, 500, 0);
        assert_eq!(capped.basis_points(7), 490);
        assert_eq!(capped.basis_points(8), 500);
        // The seventeenth reference of a week at the stated slow schedule.
        assert_eq!(Config::default().slow.basis_points(16), 0);
        assert_eq!(Config::default().slow.basis_points(17), 578);
    }

    #[test]
    fn the_fast_count_is_shared_by_all_payers_in_a_slot() {
        let mut ratchet = Ratchet::new(Config::default());
        let pool = Site([9; 32]);
        let machine = Site([1; 32]);
        // The machine walks the pool: free twice, then rated on the slot's count.
        assert_eq!(ratchet.reference(5, machine, &[pool]), 0);
        assert_eq!(ratchet.reference(5, machine, &[pool]), 0);
        assert_eq!(ratchet.reference(5, machine, &[pool]), 90);
        assert_eq!(ratchet.reference(5, machine, &[pool]), 160);
        // A different payer on the same program inherits its fifth ordinal.
        assert_eq!(ratchet.reference(5, Site([2; 32]), &[pool]), 250);
        // The machine's next is rated on the sixth.
        assert_eq!(ratchet.reference(5, machine, &[pool]), 360);
        // A new slot starts the fast count over.
        assert_eq!(ratchet.reference(6, machine, &[pool]), 0);
    }

    #[test]
    fn coming_back_all_week_pays_the_slow_ratchet() {
        let config = Config {
            slow_window_slots: 100,
            ..Config::default()
        };
        let mut ratchet = Ratchet::new(config);
        let (actor, pool, other) = (Site([1; 32]), Site([9; 32]), Site([8; 32]));
        let rates: Vec<u16> = (0..18)
            .map(|slot| ratchet.reference(slot, actor, &[pool]))
            .collect();
        assert!(rates[..16].iter().all(|rate| *rate == 0));
        assert_eq!(rates[16..], [578, 648]);
        // A transaction is rated on its most repeated subject.
        assert_eq!(ratchet.reference(18, actor, &[other, pool]), 722);
        assert_eq!(ratchet.reference(19, actor, &[other]), 0);
        // A new window forgets.
        assert_eq!(ratchet.reference(100, actor, &[pool]), 0);
        assert_eq!(ratchet.in_window.len(), 1);
    }

    #[test]
    fn the_rate_sinks_priority_or_adds_a_fee() {
        assert_eq!(effective_priority(1_000, 0), 1_000);
        assert_eq!(effective_priority(1_000, 2_500), 750);
        assert_eq!(effective_priority(u64::MAX, 10_000), 0);
        assert_eq!(surcharge(5_000, 0), 0);
        assert_eq!(surcharge(5_000, 578), 289);
        assert_eq!(surcharge(1, 40), 1); // rounds up
        assert_eq!(surcharge(u64::MAX, 10_000), u64::MAX);
    }
}
