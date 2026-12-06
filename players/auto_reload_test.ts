/**
 * Automatic reload (notes/player-balance.md, Part 2): an empty magazine starts
 * a reload by itself, in the sim, for everyone (bots included).
 * Run: deno test -A server-community/players/auto_reload_test.ts
 */
import { assertEquals } from "jsr:@std/assert@1";
import {
  getWeapon,
  WEAPON_PISTOL,
  WEAPON_RIFLE,
  WEAPON_SHOTGUN,
  WEAPON_SWITCH_TICKS,
} from "../protocol/network.ts";
import { msToTicks } from "../shared/sim/game.ts";
import { abilityDurationTicks } from "../shared/sim/abilities.ts";
import { SHOTGUN, shellReloadOf } from "../shared/sim/weapons.ts";
import { Player } from "./Player.ts";
import { PlayerManager } from "./PlayerManager.ts";
import type { DoorsMap } from "../world/map.ts";
import { MapCollision } from "../world/MapCollision.ts";

const pistol = getWeapon(WEAPON_PISTOL);
const shotgun = getWeapon(WEAPON_SHOTGUN);
const shell = shellReloadOf(SHOTGUN)!;
const PUMP = msToTicks(shell.pumpMs);

function makePlayer(weaponId = WEAPON_PISTOL): Player {
  const p = new Player("ar", "AutoReload", "A", {
    spawn: { x: 0, z: 0, yaw: Math.PI },
  });
  p.spawnedAtTick = 0;
  p.restoreAbilityCharges();
  p.weaponId = weaponId;
  return p;
}

/** The weapon part of `Player.update`, in its order. */
function step(p: Player, from: number, to: number): void {
  for (let t = from; t <= to; t++) {
    p.tickWeaponSwitch(t);
    p.tickReload(t);
    p.tickPump(t);
    p.autoReloadIfDry(t);
  }
}

/** Fire every round, stepping the timers between shots. Returns the tick after. */
function emptyMag(p: Player, tick: number): number {
  const cooldown = p.weapon.fireCooldownTicks;
  while (p.ammoInMag > 0) {
    p.markShot(tick);
    if (p.ammoInMag > 0) step(p, tick + 1, tick + cooldown);
    tick += cooldown;
  }
  return tick;
}

Deno.test("mag gun: the shot that empties the mag starts a reload the same tick", () => {
  const p = makePlayer();
  const spares = p.spareClips;
  const t = emptyMag(p, 0) - pistol.fireCooldownTicks;
  assertEquals(p.ammoInMag, 0);
  assertEquals(p.isReloading(), false);
  step(p, t, t); // Weapons phase fired at t; MovePhysics runs at t.
  assertEquals(p.isReloading(), true);
  assertEquals(p.reloadEndsAtTick, t + pistol.reloadTicks);
  step(p, t + 1, t + pistol.reloadTicks);
  assertEquals(p.ammoInMag, pistol.magSize);
  assertEquals(p.spareClips, spares - 1);
});

Deno.test("a mag that isn't empty never auto-reloads", () => {
  const p = makePlayer();
  p.markShot(0);
  step(p, 0, 200);
  assertEquals(p.isReloading(), false);
  assertEquals(p.ammoInMag, pistol.magSize - 1);
});

Deno.test("no spares: nothing happens", () => {
  const p = makePlayer();
  let t = 0;
  while (p.spareClips > 0 || p.ammoInMag > 0) {
    t = emptyMag(p, t);
    step(p, t, t + pistol.reloadTicks);
    t += pistol.reloadTicks + 1;
  }
  assertEquals(p.ammoInMag, 0);
  assertEquals(p.spareClips, 0);
  assertEquals(p.autoReloadIfDry(t), false);
  assertEquals(p.isReloading(), false);
});

Deno.test("shell gun: an empty tube pumps first, then loads shell by shell", () => {
  const p = makePlayer(WEAPON_SHOTGUN);
  const t = emptyMag(p, 0) - shotgun.fireCooldownTicks;
  assertEquals(p.ammoInMag, 0);
  step(p, t, t);
  assertEquals(p.isPumping(), true, "the last shot's pump runs first");
  assertEquals(p.isReloading(), false);
  step(p, t + 1, t + PUMP);
  assertEquals(p.isPumping(), false);
  assertEquals(p.isReloading(), true);
  assertEquals(p.shellReloadNextAtTick !== null, true);
});

Deno.test("shell gun: a fire press still interrupts the auto load", () => {
  const p = makePlayer(WEAPON_SHOTGUN);
  let t = emptyMag(p, 0) - shotgun.fireCooldownTicks;
  step(p, t, t + PUMP);
  t += PUMP;
  const firstShell = p.shellReloadNextAtTick!;
  step(p, t + 1, firstShell);
  assertEquals(p.ammoInMag, 1);
  assertEquals(p.tryInterruptShellReload(firstShell + 1), true);
  step(p, firstShell + 1, firstShell + 1 + PUMP);
  // One shell in the tube: not dry, so it stays interrupted.
  assertEquals(p.ammoInMag, 1);
  assertEquals(p.isReloading(), false);
});

Deno.test("switching to a dry gun reloads after the draw, not during it", () => {
  const p = makePlayer();
  // Empty the rifle while the auto reload is held off by a switch away.
  p.weaponId = WEAPON_RIFLE;
  let t = emptyMag(p, 0);
  assertEquals(p.trySwitchWeapon(WEAPON_PISTOL, t), true);
  step(p, t, t + WEAPON_SWITCH_TICKS);
  t += WEAPON_SWITCH_TICKS + 1;
  assertEquals(p.trySwitchWeapon(WEAPON_RIFLE, t), true);
  step(p, t, t + WEAPON_SWITCH_TICKS - 1);
  assertEquals(p.isReloading(), false, "no reload while drawing");
  step(p, t + WEAPON_SWITCH_TICKS, t + WEAPON_SWITCH_TICKS);
  assertEquals(p.weaponId, WEAPON_RIFLE);
  assertEquals(p.isReloading(), true);
});

Deno.test("free ammo (unlimited / Bullets) never auto-reloads", () => {
  const p = makePlayer();
  emptyMag(p, 0);
  p.unlimitedAmmo = true;
  assertEquals(p.autoReloadIfDry(1_000), false);
  p.unlimitedAmmo = false;

  const q = makePlayer();
  const t = emptyMag(q, 0);
  assertEquals(q.tryActivateAbility("bullets", t), true);
  assertEquals(q.autoReloadIfDry(t + 1), false);
  // Bullets ends: the dry mag reloads.
  const after = t + abilityDurationTicks("bullets") + 1;
  assertEquals(q.autoReloadIfDry(after), true);
});

Deno.test("dead or connection issue: no auto reload", () => {
  const p = makePlayer();
  const t = emptyMag(p, 0);
  p.connectionIssue = true;
  assertEquals(p.autoReloadIfDry(t), false);
  p.connectionIssue = false;
  p.alive = false;
  assertEquals(p.autoReloadIfDry(t), false);
});

function testMap(): DoorsMap {
  return {
    name: "auto-reload-test",
    version: 1,
    bounds: { minX: -100, maxX: 100, minZ: -100, maxZ: 100 },
    gridSize: 1,
    walls: [],
    teamA: { corners: [0, 1], edge: "south", doorHalfWidth: 2, spawnRadius: 4 },
    teamB: { corners: [2, 3], edge: "north", doorHalfWidth: 2, spawnRadius: 4 },
  };
}

Deno.test("Player.update runs it: a dry mag reloads with no reload request", () => {
  const collision = new MapCollision(testMap());
  const players = new PlayerManager(collision, { damageRandom: () => 0.5 });
  const p = players.add("u", "U", "A");
  const t = emptyMag(p, 10);
  assertEquals(p.ammoInMag, 0);
  p.update(collision, t);
  assertEquals(p.isReloading(), true);
});
