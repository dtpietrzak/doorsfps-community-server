/**
 * The sim switches a zombots match turns on (notes/zombots.md steps 12a/12b):
 * unarmed starts and downed humans. (Shots passing through teammates is no
 * longer a zombots switch: there is no friendly fire in any mode.) The live
 * runtime and replay rebuilds both read this one value.
 */
import type { ZombotsSimRules } from "./PlayerManager.ts";

export const ZOMBOTS_SIM_RULES: Readonly<ZombotsSimRules> = Object.freeze({
  armedWeapons: true,
  downedState: true,
});

/** Occupancy mode id of a zombots runtime (DOORS_MODE_ID). */
export const ZOMBOTS_MODE_ID = "zombots";
