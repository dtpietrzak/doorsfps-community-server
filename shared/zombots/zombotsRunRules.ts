/**
 * Run conventions the online runtime (`runtime/zombotsRuntime.ts`) and the
 * singleplayer driver (`client/src/game/zombots/zombotsLocalDriver.ts`) must
 * agree on, kept here so neither writes its own copy (notes/zombots.md
 * step 38): zombie ids and names, the way a zombie faces on arrival, the
 * wave-survived payout, and the intermission's next-wave tick.
 */

import type { ZombotsMatch } from "./ZombotsMatch.ts";
import type { ZombotsPointsIntent, ZompointsLedger } from "./zompoints.ts";
import {
  ZOMBOT_GRANDPA_ID_PREFIX,
  ZOMBOT_TALL_ID_PREFIX,
  ZOMBOT_ZOMBIE_ID_PREFIX,
} from "./tallZombot.ts";
import { ZOMBOTS_TUNING } from "./zombotsTuning.ts";

/**
 * The id for the run's `seq`-th zombie (1-based). The client renderer reads
 * the prefix, so online and local must build ids the same way.
 */
export function zombotZombieId(kind: { grandpa: boolean; tall: boolean }, seq: number): string {
  if (kind.grandpa) return `${ZOMBOT_GRANDPA_ID_PREFIX}${seq}`;
  if (kind.tall) return `${ZOMBOT_TALL_ID_PREFIX}${seq}`;
  return `${ZOMBOT_ZOMBIE_ID_PREFIX}${seq}`;
}

/** Display name for the run's `seq`-th zombie. */
export function zombotZombieName(seq: number): string {
  return seq === 1 ? "zombie" : `zombie${seq}`;
}

export function isGrandpaZombotId(id: string): boolean {
  return id.startsWith(ZOMBOT_GRANDPA_ID_PREFIX);
}

type Bounds = { minX: number; maxX: number; minZ: number; maxZ: number };

/**
 * Player yaw (forward is (-sin, -cos)) for a zombie standing at `p` that
 * faces the map center: on spawn and on a stuck relocate.
 */
export function zombieArrivalYaw(bounds: Bounds, p: { x: number; z: number }): number {
  const cx = (bounds.minX + bounds.maxX) * 0.5;
  const cz = (bounds.minZ + bounds.maxZ) * 0.5;
  return Math.atan2(-(cx - p.x), -(cz - p.z));
}

/**
 * A zombie's bite only connects when its body is on the target: planar
 * centers within `ZOMBOTS_TUNING.zombie.meleeRange` (the swing's ray is
 * longer). Same reach the brain swings at.
 */
export function zombieBiteInReach(
  attacker: { x: number; z: number },
  victim: { x: number; z: number },
): boolean {
  const dx = attacker.x - victim.x;
  const dz = attacker.z - victim.z;
  const reach = ZOMBOTS_TUNING.zombie.meleeRange;
  return dx * dx + dz * dz <= reach * reach;
}

/** `waveCleared`: every human in the run who is not downed gets the wave bonus. */
export function payWaveSurvived(
  match: Pick<ZombotsMatch, "humans" | "downed">,
  ledger: ZompointsLedger,
): ZombotsPointsIntent[] {
  const living = [...match.humans].filter((id) => !match.downed.has(id));
  return ledger.awardWaveSurvived(living);
}

/**
 * The HUD's next-wave tick: fixed once when an intermission starts (so the
 * countdown never re-anchors on its own), 0 outside intermissions.
 */
export class ZombotsWaveClock {
  private lastPhase: ZombotsMatch["phase"] = "waiting";
  private next = 0;

  get nextWaveAtTick(): number {
    return this.next;
  }

  /** Call once per step, after `match.tick`. */
  track(match: Pick<ZombotsMatch, "phase" | "msUntilNextWave">, tick: number, tickMs: number): void {
    const phase = match.phase;
    if (phase === "intermission" && this.lastPhase !== "intermission") {
      this.next = tick + Math.round(match.msUntilNextWave / tickMs);
    }
    if (phase !== "intermission") this.next = 0;
    this.lastPhase = phase;
  }
}
