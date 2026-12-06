/**
 * Player balance rules (notes/player-balance.md, Parts 3 and 5): pure
 * functions the server sim (`Player` / `PlayerManager`) and the in-browser
 * bot arena both call, so the two can't drift apart.
 *
 * - Overshield (mercy): 3 deaths in a row with no kill turns it on. It is a
 *   shield pool equal to max health, spent before health, refilled at every
 *   respawn while on, and removed only by a kill.
 * - Bounty: a 3-kill streak without dying turns it on; dying removes it. The
 *   bounty player takes 25% more damage and deals 25% less.
 *
 * Only open (casual) matches and bot arena run these rules.
 */

export const OVERSHIELD_DEATHS = 3;
export const BOUNTY_KILLS = 3;
export const BOUNTY_DAMAGE_TAKEN = 1.25;
export const BOUNTY_DAMAGE_DEALT = 0.75;

export type BalanceState = {
  /** Deaths since the last kill (the overshield trigger). */
  readonly deathsSinceKill: number;
  /** Kills since the last death (the bounty trigger). */
  readonly killsSinceDeath: number;
  /** Has the overshield: the pool refills at every respawn until a kill. */
  readonly overshieldActive: boolean;
  readonly bounty: boolean;
};

export const BALANCE_STATE_INITIAL: BalanceState = Object.freeze({
  deathsSinceKill: 0,
  killsSinceDeath: 0,
  overshieldActive: false,
  bounty: false,
});

export function isInitialBalanceState(s: BalanceState): boolean {
  return s.deathsSinceKill === 0 && s.killsSinceDeath === 0 &&
    !s.overshieldActive && !s.bounty;
}

/** The killer's state after a kill: the overshield ends, the streak grows. */
export function balanceOnKill(s: BalanceState): BalanceState {
  const killsSinceDeath = s.killsSinceDeath + 1;
  return {
    deathsSinceKill: 0,
    killsSinceDeath,
    overshieldActive: false,
    bounty: s.bounty || killsSinceDeath >= BOUNTY_KILLS,
  };
}

/** The victim's state after a death: the bounty ends, the overshield may start. */
export function balanceOnDeath(s: BalanceState): BalanceState {
  const deathsSinceKill = s.deathsSinceKill + 1;
  return {
    deathsSinceKill,
    killsSinceDeath: 0,
    overshieldActive: s.overshieldActive || deathsSinceKill >= OVERSHIELD_DEATHS,
    bounty: false,
  };
}

/** Shield pool a spawn starts with: max health while the overshield is on. */
export function overshieldOnSpawn(s: BalanceState, maxHealth: number): number {
  return s.overshieldActive ? Math.max(0, maxHealth) : 0;
}

/**
 * Bounty damage multipliers (shooter deals less, victim takes more; both
 * apply when both have one). A hit that dealt damage still deals at least 1.
 */
export function scaleBalanceDamage(
  damage: number,
  shooterBounty: boolean,
  victimBounty: boolean,
): number {
  if (!(damage > 0)) return damage;
  if (!shooterBounty && !victimBounty) return damage;
  let scaled = damage;
  if (shooterBounty) scaled *= BOUNTY_DAMAGE_DEALT;
  if (victimBounty) scaled *= BOUNTY_DAMAGE_TAKEN;
  return Math.max(1, Math.round(scaled));
}

/** Damage takes from the shield first and the rest from health. */
export function absorbDamage(
  damage: number,
  shield: number,
  health: number,
): { shield: number; health: number } {
  const hit = Math.max(0, damage);
  const fromShield = Math.min(Math.max(0, shield), hit);
  return {
    shield: Math.max(0, shield) - fromShield,
    health: Math.max(0, health - (hit - fromShield)),
  };
}
