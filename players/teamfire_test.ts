/**
 * No friendly fire, in any mode: shots pass through teammates untouched.
 */
import { assertEquals, assertExists } from "jsr:@std/assert@1";
import { PlayerManager } from "./PlayerManager.ts";
import {
  SPAWN_INVULN_TICKS,
} from "../protocol/network.ts";
import { MapCollision } from "../world/MapCollision.ts";
import type { DoorsMap } from "../world/map.ts";
import { PISTOL } from "../shared/sim/weapons.ts";

const miniMap: DoorsMap = {
  name: "test",
  version: 1,
  bounds: { minX: -50, maxX: 50, minZ: -50, maxZ: 50 },
  gridSize: 1,
  walls: [],
  teamA: {
    corners: [0, 1],
    edge: "south",
    doorHalfWidth: 2,
    spawnRadius: 4,
  },
  teamB: {
    corners: [2, 3],
    edge: "north",
    doorHalfWidth: 2,
    spawnRadius: 4,
  },
};

function makeManager(damageSample = 0.5): PlayerManager {
  return new PlayerManager(new MapCollision(miniMap), {
    damageRandom: () => damageSample,
  });
}

/** Past spawn protection; large enough for fire cooldown too. */
const TICK = SPAWN_INVULN_TICKS + 60;

/** Place shooter facing victim at known coords and stamp lag-comp poses. */
function placeForShot(
  shooter: {
    x: number;
    y: number;
    z: number;
    yaw: number;
    pitch: number;
    spawnedAtTick: number;
    health: number;
    recordPose: (t: number) => void;
  },
  victim: {
    x: number;
    y: number;
    z: number;
    spawnedAtTick: number;
    health: number;
    recordPose: (t: number) => void;
  },
  opts?: { shooterHealth?: number; victimHealth?: number },
): void {
  // yaw=0 → look dir (0, 0, -1)
  shooter.x = 0;
  shooter.y = 1.7;
  shooter.z = 5;
  shooter.yaw = 0;
  shooter.pitch = 0;
  shooter.spawnedAtTick = 0;
  shooter.health = opts?.shooterHealth ?? 100;
  for (let t = TICK - 16; t <= TICK; t++) shooter.recordPose(t);

  victim.x = 0;
  victim.y = 1.7;
  victim.z = 0;
  victim.spawnedAtTick = 0;
  victim.health = opts?.victimHealth ?? 100;
  for (let t = TICK - 16; t <= TICK; t++) victim.recordPose(t);
}

const SHOT = {
  yaw: 0,
  pitch: 0,
  clientTick: TICK,
  origin: [0, 1.7, 5] as [number, number, number],
};

Deno.test("no friendly fire: a teammate in the line of fire takes nothing", () => {
  const pm = makeManager();
  const shooter = pm.add("s1", "Shooter", "A");
  const mate = pm.add("v1", "Mate", "A");
  placeForShot(shooter, mate);

  const outcome = pm.handleShoot("s1", TICK, SHOT);

  assertExists(outcome);
  assertEquals(outcome!.shot.hitId, null);
  assertEquals(outcome!.damages, undefined);
  assertEquals(mate.health, 100);
  assertEquals(shooter.health, 100);
  assertEquals(mate.activeHitSlowStacks(TICK), 0);
  assertEquals(shooter.activeHitSlowStacks(TICK), 0);
});

Deno.test("no friendly fire: the shot passes through a teammate to the enemy behind", () => {
  const pm = makeManager();
  const shooter = pm.add("s1", "Shooter", "A");
  const mate = pm.add("m1", "Mate", "A");
  const enemy = pm.add("e1", "Enemy", "B");
  placeForShot(shooter, enemy);
  mate.x = 0;
  mate.y = 1.7;
  mate.z = 2.5;
  mate.spawnedAtTick = 0;
  for (let t = TICK - 16; t <= TICK; t++) mate.recordPose(t);

  const outcome = pm.handleShoot("s1", TICK, SHOT);

  assertExists(outcome);
  assertEquals(outcome!.shot.hitId, "e1");
  assertEquals(outcome!.damages!.length, 1);
  assertEquals(outcome!.damages![0]!.targetId, "e1");
  assertEquals(mate.health, 100);
  assertEquals(shooter.health, 100);
  assertEquals(enemy.health, 100 - PISTOL.headDamage);
});

Deno.test("enemy hit does not damage shooter", () => {
  const pm = makeManager();
  const shooter = pm.add("s1", "Shooter", "A");
  const victim = pm.add("v1", "Enemy", "B");
  placeForShot(shooter, victim);

  const outcome = pm.handleShoot("s1", TICK, {
    yaw: 0,
    pitch: 0,
    clientTick: TICK,
    origin: [0, 1.7, 5],
  });

  assertExists(outcome);
  assertEquals(outcome!.shot.hitId, "v1");
  assertEquals(outcome!.damages!.length, 1);
  assertEquals(outcome!.damages![0]!.targetId, "v1");
  assertEquals(victim.health, 100 - PISTOL.headDamage);
  assertEquals(shooter.health, 100);
  assertEquals(outcome!.damages![0]!.hitSlowStacks, 1);
  assertEquals(victim.activeHitSlowStacks(TICK), 1);
  assertEquals(shooter.activeHitSlowStacks(TICK), 0);
});

Deno.test("damage variation marks only upper-tail rolls as critical", () => {
  const pm = makeManager(0.91);
  const shooter = pm.add("s1", "Shooter", "A");
  const victim = pm.add("v1", "Enemy", "B");
  placeForShot(shooter, victim);

  const outcome = pm.handleShoot("s1", TICK, {
    yaw: 0,
    pitch: 0,
    clientTick: TICK,
    origin: [0, 1.7, 5],
  });

  assertExists(outcome?.damages);
  // Head hit, top-band roll: +5 and critical.
  assertEquals(outcome!.damages![0]!.damage, PISTOL.headDamage + 5);
  assertEquals(outcome!.damages![0]!.critical, true);
});
