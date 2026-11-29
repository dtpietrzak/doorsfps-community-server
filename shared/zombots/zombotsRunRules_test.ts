import { assert, assertEquals } from "@std/assert";
import { isTallZombotId, isZombotZombieId } from "./tallZombot.ts";
import { windowCrawlWishDirection } from "./windowCrawl.ts";
import { ZOMBOTS_TUNING } from "./zombotsTuning.ts";
import {
  isGrandpaZombotId,
  payWaveSurvived,
  zombieArrivalYaw,
  zombieBiteInReach,
  ZombotsWaveClock,
  zombotZombieId,
  zombotZombieName,
} from "./zombotsRunRules.ts";
import { ZompointsLedger } from "./zompoints.ts";

Deno.test("zombie ids carry the prefix the renderer reads; a mini-grandpa is a grandpa", () => {
  assertEquals(zombotZombieId({ grandpa: false, tall: false }, 3), "bot:zombie-3");
  assertEquals(zombotZombieId({ grandpa: true, tall: false }, 7), "bot:zombie-grandpa-7");
  assertEquals(zombotZombieId({ grandpa: false, tall: true }, 9), "bot:zombie-tall-9");
  assertEquals(zombotZombieId({ grandpa: true, tall: true }, 2), "bot:zombie-grandpa-2");
  assert(isGrandpaZombotId("bot:zombie-grandpa-7"));
  assert(isTallZombotId("bot:zombie-tall-9"));
  assert(isZombotZombieId("bot:zombie-grandpa-7"));
  assertEquals(zombotZombieName(1), "zombie");
  assertEquals(zombotZombieName(4), "zombie4");
});

Deno.test("a zombie arrives facing the map center (forward is -sin, -cos)", () => {
  const bounds = { minX: -10, maxX: 10, minZ: -10, maxZ: 10 };
  const yaw = zombieArrivalYaw(bounds, { x: 0, z: 8 });
  // Looking toward -Z from +Z.
  assert(Math.abs(-Math.sin(yaw)) < 1e-9);
  assert(Math.abs(-Math.cos(yaw) - -1) < 1e-9);
});

Deno.test("a bite connects only within the planar melee range", () => {
  const r = ZOMBOTS_TUNING.zombie.meleeRange;
  assert(zombieBiteInReach({ x: 0, z: 0 }, { x: r, z: 0 }));
  assert(!zombieBiteInReach({ x: 0, z: 0 }, { x: r + 0.01, z: 0 }));
});

Deno.test("wave bonus pays only humans who are still standing", () => {
  const ledger = new ZompointsLedger();
  ledger.join("a");
  ledger.join("b");
  const paid = payWaveSurvived({ humans: new Set(["a", "b"]), downed: new Set(["b"]) }, ledger);
  assertEquals(paid.map((p) => p.playerId), ["a"]);
});

Deno.test("the wave clock fixes the next-wave tick once per intermission", () => {
  const clock = new ZombotsWaveClock();
  clock.track({ phase: "intermission", msUntilNextWave: 1000 }, 10, 1000 / 60);
  assertEquals(clock.nextWaveAtTick, 70);
  clock.track({ phase: "intermission", msUntilNextWave: 500 }, 11, 1000 / 60);
  assertEquals(clock.nextWaveAtTick, 70);
  clock.track({ phase: "wave", msUntilNextWave: 0 }, 80, 1000 / 60);
  assertEquals(clock.nextWaveAtTick, 0);
});

Deno.test("the crawl wish direction is the unit WASD move in the moveStep basis", () => {
  assertEquals(
    windowCrawlWishDirection({ forward: false, backward: false, left: false, right: false, yaw: 0 }),
    null,
  );
  assertEquals(
    windowCrawlWishDirection({ forward: true, backward: true, left: false, right: false, yaw: 0 }),
    null,
  );
  const fwd = windowCrawlWishDirection({ forward: true, backward: false, left: false, right: false, yaw: 0 })!;
  assertEquals(fwd, { x: -0, z: -1 });
  const diag = windowCrawlWishDirection({ forward: true, backward: false, left: false, right: true, yaw: 0 })!;
  assert(Math.abs(Math.hypot(diag.x, diag.z) - 1) < 1e-12);
});
