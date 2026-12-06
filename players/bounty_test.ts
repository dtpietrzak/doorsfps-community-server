/**
 * Bounty (notes/player-balance.md, Part 5): a 3-kill streak without dying.
 * The bounty player takes 25% more damage and deals 25% less; dying ends it.
 * Run: deno test -A server-community/players/bounty_test.ts
 */
import { assertEquals, assertExists } from "jsr:@std/assert@1";
import { NetEvents, SPAWN_INVULN_TICKS } from "../protocol/network.ts";
import { MapCollision } from "../world/MapCollision.ts";
import type { DoorsMap } from "../world/map.ts";
import { PISTOL } from "../shared/sim/weapons.ts";
import {
  BOUNTY_DAMAGE_DEALT,
  BOUNTY_DAMAGE_TAKEN,
  BOUNTY_KILLS,
} from "../shared/sim/balanceRules.ts";
import { captureCheckpointState } from "../replay/authoritativeCheckpoint.ts";
import { compareCheckpoints } from "../replay/checkpointValidation.ts";
import { decodeGamePacket, encodeGamePacket } from "../shared/net/codec.ts";
import type { Player } from "./Player.ts";
import { PlayerManager } from "./PlayerManager.ts";

const miniMap: DoorsMap = {
  name: "bounty-test",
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

/** Shooter at z=5 looking down -z at the victim at z=0; others parked away. */
function place(pm: PlayerManager, shooter: Player, victim: Player, tick: number): void {
  let park = 20;
  for (const p of pm.all()) {
    if (p === shooter || p === victim) continue;
    p.x = park;
    p.z = 20;
    park += 3;
  }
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
    for (const p of pm.all()) p.recordPose(t);
  }
}

let clock = SPAWN_INVULN_TICKS + 100;

function shoot(pm: PlayerManager, shooter: Player, victim: Player) {
  clock += 120;
  place(pm, shooter, victim, clock);
  return pm.handleShoot(shooter.id, clock, {
    yaw: 0,
    pitch: 0,
    clientTick: clock,
    origin: [0, 1.7, 5],
  });
}

function kill(pm: PlayerManager, shooter: Player, victim: Player): void {
  victim.health = 1;
  victim.overshield = 0;
  assertExists(shoot(pm, shooter, victim));
  assertEquals(victim.alive, false, "victim died");
}

function respawn(p: Player): void {
  clock += 1;
  p.respawn({ x: 0, z: 0, yaw: 0 }, clock);
  p.spawnedAtTick = 0;
}

/** `killer` kills BOUNTY_KILLS different players (nobody gets a shield). */
function streak(pm: PlayerManager, killer: Player): void {
  for (let i = 0; i < BOUNTY_KILLS; i++) {
    const v = pm.add(`v${killer.id}${i}`, `V${i}`, killer.team === "A" ? "B" : "A");
    kill(pm, killer, v);
  }
}

/** Damage one head shot from `shooter` does to a full-health `victim`. */
function headShot(pm: PlayerManager, shooter: Player, victim: Player): number {
  respawn(victim);
  const before = victim.health;
  shoot(pm, shooter, victim);
  return before - victim.health;
}

Deno.test("a 3-kill streak gives a bounty; dying ends it", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  for (let i = 0; i < BOUNTY_KILLS - 1; i++) {
    kill(pm, a, pm.add(`x${i}`, `X${i}`, "B"));
  }
  assertEquals(a.balance.bounty, false);
  kill(pm, a, pm.add("x-last", "XL", "B"));
  assertEquals(a.balance.bounty, true);
  assertEquals(a.balance.killsSinceDeath, BOUNTY_KILLS);
  kill(pm, b, a);
  assertEquals(a.balance.bounty, false);
  assertEquals(a.balance.killsSinceDeath, 0);
});

Deno.test("bounty shooter deals 25% less", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  assertEquals(headShot(pm, a, b), PISTOL.headDamage);
  streak(pm, a);
  assertEquals(
    headShot(pm, a, b),
    Math.round(PISTOL.headDamage * BOUNTY_DAMAGE_DEALT),
  );
});

Deno.test("bounty victim takes 25% more; both bounties stack", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  streak(pm, b);
  assertEquals(
    headShot(pm, a, b),
    Math.round(PISTOL.headDamage * BOUNTY_DAMAGE_TAKEN),
  );
  streak(pm, a);
  assertEquals(
    headShot(pm, a, b),
    Math.round(PISTOL.headDamage * BOUNTY_DAMAGE_DEALT * BOUNTY_DAMAGE_TAKEN),
  );
});

Deno.test("One-shot is still lethal from a bounty shooter", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  streak(pm, a);
  respawn(b);
  a.restoreAbilityCharges();
  assertEquals(a.tryActivateAbility("oneShot", clock + 119), true);
  shoot(pm, a, b);
  assertEquals(b.alive, false);
});

Deno.test("rules off (ranked / raid / zombots): no bounty, normal damage", () => {
  const pm = makeManager(false);
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  streak(pm, a);
  assertEquals(a.balance.bounty, false);
  assertEquals(headShot(pm, a, b), PISTOL.headDamage);
});

Deno.test("snapshot and codec carry the bounty bit; checkpoint round-trips", () => {
  const pm = makeManager();
  const a = pm.add("a", "A", "A");
  const b = pm.add("b", "B", "B");
  streak(pm, a);
  const rowA = a.toSnapshot(clock, "motion");
  const rowB = b.toSnapshot(clock, "motion");
  assertEquals(rowA.bounty, true);
  assertEquals(rowB.bounty, undefined);
  const bytes = encodeGamePacket(NetEvents.Snapshot, {
    tick: clock,
    scores: { A: 0, B: 0 },
    players: [rowA, rowB],
  });
  assertExists(bytes);
  const decoded = decodeGamePacket(bytes!) as {
    payload: { players: { id: string; bounty?: boolean }[] };
  };
  const players = decoded.payload.players;
  assertEquals(players.find((p) => p.id === "a")?.bounty, true);
  assertEquals(players.find((p) => p.id === "b")?.bounty, undefined);

  const cp = captureCheckpointState(pm, clock, "m", undefined, {
    allowPendingEvents: true,
  });
  assertEquals(cp.players.find((p) => p.id === "a")?.balance?.bounty, true);
  const restored = makeManager(false);
  restored.restoreFromCheckpoint(cp);
  assertEquals(restored.get("a")?.balance.bounty, true);
  const again = captureCheckpointState(restored, clock, "m", undefined, {
    allowPendingEvents: true,
  });
  assertEquals(compareCheckpoints(cp, again, clock), null);
});
