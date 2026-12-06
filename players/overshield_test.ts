/**
 * Overshield (notes/player-balance.md, Part 3): open-match mercy shield.
 * Run: deno test -A server-community/players/overshield_test.ts
 */
import { assert, assertEquals, assertExists } from "jsr:@std/assert@1";
import { SPAWN_INVULN_TICKS } from "../protocol/network.ts";
import { MapCollision } from "../world/MapCollision.ts";
import type { DoorsMap } from "../world/map.ts";
import { PISTOL } from "../shared/sim/weapons.ts";
import { OVERSHIELD_DEATHS } from "../shared/sim/balanceRules.ts";
import { captureCheckpointState } from "../replay/authoritativeCheckpoint.ts";
import { compareCheckpoints } from "../replay/checkpointValidation.ts";
import { decodeGamePacket, encodeGamePacket } from "../shared/net/codec.ts";
import { NetEvents } from "../protocol/network.ts";
import type { Player } from "./Player.ts";
import { PlayerManager } from "./PlayerManager.ts";

const miniMap: DoorsMap = {
  name: "overshield-test",
  version: 1,
  bounds: { minX: -50, maxX: 50, minZ: -50, maxZ: 50 },
  gridSize: 1,
  walls: [],
  teamA: { corners: [0, 1], edge: "south", doorHalfWidth: 2, spawnRadius: 4 },
  teamB: { corners: [2, 3], edge: "north", doorHalfWidth: 2, spawnRadius: 4 },
};

function makeManager(balance = true): PlayerManager {
  const pm = new PlayerManager(new MapCollision(miniMap), {
    damageRandom: () => 0.5,
  });
  pm.setBalanceRules(balance);
  return pm;
}

/** Shooter at z=5 looking down -z at the victim at z=0, poses stamped. */
function place(shooter: Player, victim: Player, tick: number): void {
  shooter.x = 0;
  shooter.y = 1.7;
  shooter.z = 5;
  shooter.yaw = 0;
  shooter.pitch = 0;
  shooter.spawnedAtTick = 0;
  victim.x = 0;
  victim.y = 1.7;
  victim.z = 0;
  victim.spawnedAtTick = Math.min(victim.spawnedAtTick, tick - SPAWN_INVULN_TICKS - 1);
  for (let t = tick - 16; t <= tick; t++) {
    shooter.recordPose(t);
    victim.recordPose(t);
  }
}

let clock = SPAWN_INVULN_TICKS + 100;

function shoot(pm: PlayerManager, shooter: Player, victim: Player) {
  clock += 120;
  place(shooter, victim, clock);
  return pm.handleShoot(shooter.id, clock, {
    yaw: 0,
    pitch: 0,
    clientTick: clock,
    origin: [0, 1.7, 5],
  });
}

/** One-shot kill: drop the victim to 1 HP with no shield, then shoot. */
function kill(pm: PlayerManager, shooter: Player, victim: Player): void {
  victim.health = 1;
  victim.overshield = 0;
  const out = shoot(pm, shooter, victim);
  assertExists(out);
  assertEquals(victim.alive, false, "victim died");
}

function respawn(p: Player): void {
  clock += 1;
  p.respawn({ x: 0, z: 0, yaw: 0 }, clock);
  p.spawnedAtTick = 0;
}

function shieldUp(pm: PlayerManager, killer: Player, victim: Player): void {
  for (let i = 0; i < OVERSHIELD_DEATHS; i++) {
    kill(pm, killer, victim);
    respawn(victim);
  }
}

Deno.test("3 deaths with no kill: the next spawn has a shield equal to max health", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  kill(pm, a, b);
  respawn(b);
  kill(pm, a, b);
  respawn(b);
  assertEquals(b.overshield, 0);
  kill(pm, a, b);
  assertEquals(b.balance.overshieldActive, true);
  assertEquals(b.overshield, 0, "dead: nothing until the spawn");
  respawn(b);
  assertEquals(b.overshield, b.maxHealth);
  assertEquals(b.health, b.maxHealth);
});

Deno.test("damage takes the shield first, then health", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  // A shooter with no streak: `a` has a bounty after three kills (Part 5)
  // and would deal 25% less.
  const c = pm.add("c", "C", "A");
  const out = shoot(pm, c, b);
  assertExists(out);
  assertEquals(b.health, b.maxHealth);
  assertEquals(b.overshield, b.maxHealth - PISTOL.headDamage);
  // Drain past the shield: the rest comes off health.
  b.overshield = 10;
  shoot(pm, c, b);
  assertEquals(b.overshield, 0);
  assertEquals(b.health, b.maxHealth - (PISTOL.headDamage - 10));
});

Deno.test("a kill removes the shield at once; respawns stop refilling it", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  assert(b.overshield > 0);
  // b kills someone: shield gone now, part-used or not.
  const c = pm.add("c", "C", "A");
  // Out of the shooter's spot so the shot reaches c.
  a.x = 30;
  for (let t = clock; t <= clock + 140; t++) a.recordPose(t);
  kill(pm, b, c);
  assertEquals(b.overshield, 0);
  assertEquals(b.balance.overshieldActive, false);
  kill(pm, a, b);
  respawn(b);
  assertEquals(b.overshield, 0);
});

Deno.test("while active, every respawn refills it", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  kill(pm, a, b);
  respawn(b);
  assertEquals(b.overshield, b.maxHealth);
  assertEquals(b.balance.deathsSinceKill, OVERSHIELD_DEATHS + 1);
});

Deno.test("One-shot is still lethal through the shield", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  a.restoreAbilityCharges();
  // shoot() fires at clock + 120: activate one tick before.
  assertEquals(a.tryActivateAbility("oneShot", clock + 119), true);
  shoot(pm, a, b);
  assertEquals(b.alive, false);
});

Deno.test("rules off (ranked / raid / zombots): no shield, and turning off clears it", () => {
  const off = makeManager(false);
  const a = off.add("a", "A", "A");
  const b = off.add("b", "B", "B");
  shieldUp(off, a, b);
  assertEquals(b.overshield, 0);
  assertEquals(b.balance.deathsSinceKill, 0);

  const on = makeManager();
  const c = on.add("c", "C", "A");
  const d = on.add("d", "D", "B");
  shieldUp(on, c, d);
  assert(d.overshield > 0);
  on.setBalanceRules(false);
  assertEquals(d.overshield, 0);
  assertEquals(d.balance.overshieldActive, false);
});

Deno.test("snapshot carries the pool, and the per-player codec extension round-trips it", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  const rowB = b.toSnapshot(clock, "motion");
  assertEquals(rowB.overshield, b.maxHealth);
  const rowA = a.toSnapshot(clock, "motion");
  assertEquals(rowA.overshield, undefined);

  const packet = {
    tick: clock,
    scores: { A: 0, B: 0 },
    players: [rowA, rowB],
  };
  const bytes = encodeGamePacket(NetEvents.Snapshot, packet);
  assertExists(bytes);
  const decoded = decodeGamePacket(bytes!) as {
    payload: { players: { id: string; overshield?: number }[] };
  };
  const players = decoded.payload.players;
  assertEquals(players.find((p) => p.id === "b")?.overshield, b.maxHealth);
  assertEquals(players.find((p) => p.id === "a")?.overshield, undefined);
});

Deno.test("checkpoint: balance rows and the rules flag round-trip", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  shieldUp(pm, a, b);
  b.overshield = 37;
  const cp = captureCheckpointState(pm, clock, "m", undefined, {
    allowPendingEvents: true,
  });
  assertEquals(cp.match.balance, true);
  const row = cp.players.find((p) => p.id === "b");
  assertEquals(row?.balance?.overshield, 37);
  assertEquals(row?.balance?.overshieldActive, true);

  const restored = makeManager(false);
  restored.restoreFromCheckpoint(cp);
  assertEquals(restored.getBalanceRules(), true);
  const rb = restored.get("b");
  assertExists(rb);
  assertEquals(rb.overshield, 37);
  assertEquals(rb.balance.deathsSinceKill, OVERSHIELD_DEATHS);
  const again = captureCheckpointState(restored, clock, "m", undefined, {
    allowPendingEvents: true,
  });
  assertEquals(compareCheckpoints(cp, again, clock), null);
});
