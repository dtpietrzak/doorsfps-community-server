//! Open-match overshield and bounty. Oracle: `shared/sim/balanceRules.ts`.
//!
//! Ranked, raid, and zombots leave the rules off. Checkpoints omit a player's
//! row while the state is initial and the shield pool is empty.

use doors_math::{max, min, round};

pub const OVERSHIELD_DEATHS: u32 = 3;
pub const BOUNTY_KILLS: u32 = 3;
pub const BOUNTY_DAMAGE_TAKEN: f64 = 1.25;
pub const BOUNTY_DAMAGE_DEALT: f64 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BalanceState {
    pub deaths_since_kill: u32,
    pub kills_since_death: u32,
    pub overshield_active: bool,
    pub bounty: bool,
}

impl BalanceState {
    pub const INITIAL: Self = Self {
        deaths_since_kill: 0,
        kills_since_death: 0,
        overshield_active: false,
        bounty: false,
    };

    pub const fn is_initial(self) -> bool {
        self.deaths_since_kill == 0
            && self.kills_since_death == 0
            && !self.overshield_active
            && !self.bounty
    }
}

/// The killer's state after a kill: the overshield ends, the streak grows.
pub const fn balance_on_kill(state: BalanceState) -> BalanceState {
    let kills_since_death = state.kills_since_death + 1;
    BalanceState {
        deaths_since_kill: 0,
        kills_since_death,
        overshield_active: false,
        bounty: state.bounty || kills_since_death >= BOUNTY_KILLS,
    }
}

/// The victim's state after a death: the bounty ends, the overshield may start.
pub const fn balance_on_death(state: BalanceState) -> BalanceState {
    let deaths_since_kill = state.deaths_since_kill + 1;
    BalanceState {
        deaths_since_kill,
        kills_since_death: 0,
        overshield_active: state.overshield_active || deaths_since_kill >= OVERSHIELD_DEATHS,
        bounty: false,
    }
}

/// Shield pool a spawn starts with: max health while the overshield is on.
pub fn overshield_on_spawn(state: BalanceState, max_health: f64) -> f64 {
    if state.overshield_active {
        max(0.0, max_health)
    } else {
        0.0
    }
}

/// Bounty multipliers. A hit that dealt damage still deals at least 1.
pub fn scale_balance_damage(damage: f64, shooter_bounty: bool, victim_bounty: bool) -> f64 {
    if !(damage > 0.0) || (!shooter_bounty && !victim_bounty) {
        return damage;
    }
    let mut scaled = damage;
    if shooter_bounty {
        scaled *= BOUNTY_DAMAGE_DEALT;
    }
    if victim_bounty {
        scaled *= BOUNTY_DAMAGE_TAKEN;
    }
    max(1.0, round(scaled))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbsorbedDamage {
    pub shield: f64,
    pub health: f64,
}

/// Damage takes from the shield first and the rest from health.
pub fn absorb_damage(damage: f64, shield: f64, health: f64) -> AbsorbedDamage {
    let hit = max(0.0, damage);
    let from_shield = min(max(0.0, shield), hit);
    AbsorbedDamage {
        shield: max(0.0, shield) - from_shield,
        health: max(0.0, health - (hit - from_shield)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repeat(
        mut state: BalanceState,
        step: fn(BalanceState) -> BalanceState,
        n: u32,
    ) -> BalanceState {
        for _ in 0..n {
            state = step(state);
        }
        state
    }

    #[test]
    fn overshield_on_after_three_deaths_off_at_the_next_kill() {
        let two = repeat(BalanceState::INITIAL, balance_on_death, 2);
        assert!(!two.overshield_active);
        let three = balance_on_death(two);
        assert!(three.overshield_active);
        assert!(balance_on_death(three).overshield_active);
        let kill = balance_on_kill(three);
        assert!(!kill.overshield_active);
        assert_eq!(kill.deaths_since_kill, 0);
    }

    #[test]
    fn a_kill_between_deaths_resets_the_count() {
        let mut state = repeat(BalanceState::INITIAL, balance_on_death, 2);
        state = balance_on_kill(state);
        state = repeat(state, balance_on_death, 2);
        assert!(!state.overshield_active);
        assert_eq!(state.deaths_since_kill, 2);
    }

    #[test]
    fn bounty_on_after_a_three_kill_streak_off_at_death() {
        let two = repeat(BalanceState::INITIAL, balance_on_kill, 2);
        assert!(!two.bounty);
        let three = balance_on_kill(two);
        assert!(three.bounty);
        assert!(balance_on_kill(three).bounty);
        let dead = balance_on_death(three);
        assert!(!dead.bounty);
        assert_eq!(dead.kills_since_death, 0);
    }

    #[test]
    fn overshield_and_bounty_never_overlap() {
        let shielded = repeat(BalanceState::INITIAL, balance_on_death, 3);
        let after_kills = repeat(shielded, balance_on_kill, 3);
        assert!(!after_kills.overshield_active);
        assert!(after_kills.bounty);
        let back = repeat(after_kills, balance_on_death, 3);
        assert!(!back.bounty);
        assert!(back.overshield_active);
    }

    #[test]
    fn spawn_pool_is_max_health_only_while_the_overshield_is_on() {
        assert_eq!(overshield_on_spawn(BalanceState::INITIAL, 100.0), 0.0);
        let on = repeat(BalanceState::INITIAL, balance_on_death, 3);
        assert_eq!(overshield_on_spawn(on, 100.0), 100.0);
        assert_eq!(overshield_on_spawn(on, 150.0), 150.0);
    }

    #[test]
    fn absorb_damage_shield_first_then_health() {
        assert_eq!(
            absorb_damage(30.0, 100.0, 100.0),
            AbsorbedDamage {
                shield: 70.0,
                health: 100.0
            }
        );
        assert_eq!(
            absorb_damage(130.0, 100.0, 100.0),
            AbsorbedDamage {
                shield: 0.0,
                health: 70.0
            }
        );
        assert_eq!(
            absorb_damage(30.0, 0.0, 100.0),
            AbsorbedDamage {
                shield: 0.0,
                health: 70.0
            }
        );
        assert_eq!(
            absorb_damage(500.0, 100.0, 100.0),
            AbsorbedDamage {
                shield: 0.0,
                health: 0.0
            }
        );
        assert_eq!(
            absorb_damage(-5.0, 10.0, 100.0),
            AbsorbedDamage {
                shield: 10.0,
                health: 100.0
            }
        );
    }

    #[test]
    fn scale_balance_damage_both_multipliers_and_the_one_clamp() {
        assert_eq!(scale_balance_damage(40.0, false, false), 40.0);
        assert_eq!(scale_balance_damage(40.0, true, false), 30.0);
        assert_eq!(scale_balance_damage(40.0, false, true), 50.0);
        // 40 × 0.75 × 1.25 = 37.5, which rounds to 38.
        assert_eq!(scale_balance_damage(40.0, true, true), 38.0);
        assert_eq!(scale_balance_damage(1.0, true, false), 1.0);
        assert_eq!(scale_balance_damage(0.0, true, true), 0.0);
    }

    #[test]
    fn is_initial_balance_state() {
        assert!(BalanceState::INITIAL.is_initial());
        assert!(!balance_on_death(BalanceState::INITIAL).is_initial());
    }
}
