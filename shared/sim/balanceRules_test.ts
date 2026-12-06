import { assertEquals } from "jsr:@std/assert@1";
import {
  absorbDamage,
  BALANCE_STATE_INITIAL,
  balanceOnDeath,
  balanceOnKill,
  type BalanceState,
  isInitialBalanceState,
  overshieldOnSpawn,
  scaleBalanceDamage,
} from "./balanceRules.ts";

function repeat(
  s: BalanceState,
  step: (s: BalanceState) => BalanceState,
  n: number,
): BalanceState {
  for (let i = 0; i < n; i++) s = step(s);
  return s;
}

Deno.test("overshield: on after 3 deaths with no kill, off at the next kill", () => {
  const two = repeat(BALANCE_STATE_INITIAL, balanceOnDeath, 2);
  assertEquals(two.overshieldActive, false);
  const three = balanceOnDeath(two);
  assertEquals(three.overshieldActive, true);
  // More deaths keep it.
  assertEquals(balanceOnDeath(three).overshieldActive, true);
  const kill = balanceOnKill(three);
  assertEquals(kill.overshieldActive, false);
  assertEquals(kill.deathsSinceKill, 0);
});

Deno.test("a kill between deaths resets the count", () => {
  let s = repeat(BALANCE_STATE_INITIAL, balanceOnDeath, 2);
  s = balanceOnKill(s);
  s = repeat(s, balanceOnDeath, 2);
  assertEquals(s.overshieldActive, false);
  assertEquals(s.deathsSinceKill, 2);
});

Deno.test("bounty: on after a 3-kill streak, off at death", () => {
  const two = repeat(BALANCE_STATE_INITIAL, balanceOnKill, 2);
  assertEquals(two.bounty, false);
  const three = balanceOnKill(two);
  assertEquals(three.bounty, true);
  assertEquals(balanceOnKill(three).bounty, true);
  const dead = balanceOnDeath(three);
  assertEquals(dead.bounty, false);
  assertEquals(dead.killsSinceDeath, 0);
});

Deno.test("overshield and bounty never overlap", () => {
  const shielded = repeat(BALANCE_STATE_INITIAL, balanceOnDeath, 3);
  const afterKills = repeat(shielded, balanceOnKill, 3);
  assertEquals(afterKills.overshieldActive, false);
  assertEquals(afterKills.bounty, true);
  const back = repeat(afterKills, balanceOnDeath, 3);
  assertEquals(back.bounty, false);
  assertEquals(back.overshieldActive, true);
});

Deno.test("spawn pool is max health only while the overshield is on", () => {
  assertEquals(overshieldOnSpawn(BALANCE_STATE_INITIAL, 100), 0);
  const on = repeat(BALANCE_STATE_INITIAL, balanceOnDeath, 3);
  assertEquals(overshieldOnSpawn(on, 100), 100);
  assertEquals(overshieldOnSpawn(on, 150), 150);
});

Deno.test("absorbDamage: shield first, then health", () => {
  assertEquals(absorbDamage(30, 100, 100), { shield: 70, health: 100 });
  assertEquals(absorbDamage(130, 100, 100), { shield: 0, health: 70 });
  assertEquals(absorbDamage(30, 0, 100), { shield: 0, health: 70 });
  assertEquals(absorbDamage(500, 100, 100), { shield: 0, health: 0 });
  assertEquals(absorbDamage(-5, 10, 100), { shield: 10, health: 100 });
});

Deno.test("scaleBalanceDamage: both multipliers and the ≥1 clamp", () => {
  assertEquals(scaleBalanceDamage(40, false, false), 40);
  assertEquals(scaleBalanceDamage(40, true, false), 30);
  assertEquals(scaleBalanceDamage(40, false, true), 50);
  assertEquals(scaleBalanceDamage(40, true, true), 38); // 40 × 0.75 × 1.25 = 37.5
  assertEquals(scaleBalanceDamage(1, true, false), 1);
  assertEquals(scaleBalanceDamage(0, true, true), 0);
});

Deno.test("isInitialBalanceState", () => {
  assertEquals(isInitialBalanceState(BALANCE_STATE_INITIAL), true);
  assertEquals(isInitialBalanceState(balanceOnDeath(BALANCE_STATE_INITIAL)), false);
});
