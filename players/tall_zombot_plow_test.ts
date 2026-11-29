/**
 * Tall zombots plow through other zombies (they are not solid to the tall
 * mover; the tall body still shoves them aside). Humans still block.
 * Run from server-community/:
 *   deno test -A players/tall_zombot_plow_test.ts
 */

import { assert, assertEquals } from "@std/assert";
import { PlayerManager } from "./PlayerManager.ts";
import { MapCollision } from "../world/MapCollision.ts";
import type { DoorsMap } from "../world/map.ts";
import type { PlayerInput } from "../protocol/network.ts";
import { PLAYER_CLIP_RADIUS } from "../shared/sim/playerClip.ts";

const openMap: DoorsMap = {
  name: "tall-plow-open",
  version: 1,
  bounds: { minX: -50, maxX: 50, minZ: -50, maxZ: 50 },
  gridSize: 1,
  walls: [],
  teamA: { corners: [0, 1], edge: "south", doorHalfWidth: 2, spawnRadius: 4 },
  teamB: { corners: [2, 3], edge: "north", doorHalfWidth: 2, spawnRadius: 4 },
};

const TALL = "bot:zombie-tall-17";

function place(pm: PlayerManager, id: string, x: number, z: number): void {
  const p = pm.get(id)!;
  p.x = x;
  p.y = 1.7;
  p.z = z;
  p.yaw = 0;
  p.spawnedAtTick = 0;
}

/** Forward along +Z (forward is (-sin yaw, -cos yaw)). */
function forwardPlusZ(sequence: number): PlayerInput {
  return {
    sequence,
    forward: true,
    backward: false,
    left: false,
    right: false,
    jump: false,
    sprint: false,
    crouch: false,
    yaw: Math.PI,
    pitch: 0,
  };
}

function walkTall(blockerId: string): PlayerManager {
  const pm = new PlayerManager(new MapCollision(openMap));
  pm.add(TALL, "tall", "B");
  pm.add(blockerId, "blocker", "B");
  place(pm, TALL, 0, 0);
  place(pm, blockerId, 0, 1.5);
  for (let tick = 1; tick <= 60; tick++) {
    pm.get(TALL)!.queueInput(forwardPlusZ(tick));
    pm.update(tick);
  }
  return pm;
}

Deno.test("tall zombot ignores other zombies as clip obstacles", () => {
  const pm = new PlayerManager(new MapCollision(openMap));
  for (
    const id of [
      TALL,
      "bot:zombie-1",
      "bot:zombie-grandpa-2",
      "bot:zombie-tall-34",
      "human",
    ]
  ) {
    pm.add(id, id, "A");
  }
  assertEquals(
    pm.clipObstaclesExcept(TALL).map((p) => p.id),
    ["bot:zombie-tall-34", "human"],
  );
  // The tall one stays solid to the rest of the horde.
  assert(pm.clipObstaclesExcept("bot:zombie-1").some((p) => p.id === TALL));
});

Deno.test("tall zombot plows a zombie out of its path", () => {
  const pm = walkTall("bot:zombie-1");
  const tall = pm.get(TALL)!;
  const zombie = pm.get("bot:zombie-1")!;
  assert(tall.z > 2.5, `tall should pass the zombie, z=${tall.z}`);
  assert(zombie.alive, "shoved zombie must not die from overlap");
  const d = Math.hypot(tall.x - zombie.x, tall.z - zombie.z);
  assert(d >= PLAYER_CLIP_RADIUS, `zombie left inside tall body, d=${d}`);
});

Deno.test("tall zombot is still blocked by a human", () => {
  const pm = walkTall("human");
  const tall = pm.get(TALL)!;
  const human = pm.get("human")!;
  assert(tall.z < human.z, `tall should not pass the human, z=${tall.z}`);
});
