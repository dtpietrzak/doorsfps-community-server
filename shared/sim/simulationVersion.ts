/**
 * Simulation version recorded on a replay (epic 17.2).
 *
 * This is the deterministic ruleset that produced the match. It is not the
 * wire protocol (`GAME_PROTO`), the git build (`buildSha`), the map file
 * version, or the replay file format (`REPLAY_FORMAT_VERSION`).
 *
 * Bump when the same recorded inputs and authoritative events would
 * produce different authoritative state. Presentation, packet layout, and
 * map content do not bump this.
 *
 * The live sim does not branch on this value. An omitted stamp plays on
 * this ruleset and stays unnumbered (17.4). A catalogued older ruleset is
 * a historical simulation and is not played here. Loading a file that
 * would resimulate under this version and come out wrong fails
 * (`replay-incompatible`, 17.5).
 *
 * 1: initial ruleset (spawn protection 1000 ms).
 * 2: spawn protection 500 ms.
 * 3: math pass, ulp-level sim changes.
 * 4: tap crouch slides on release, a held crouch never slides
 *    (`crouchHeldTicks` replaces the rising-edge `prevInputCrouch`).
 * 5: never used (equal to GAME_PROTO, which the 17.2 guard forbids).
 * 6: player balance (notes/player-balance.md): automatic reload on an empty
 *    magazine; open-match overshield after 3 deaths with no kill; open-match
 *    bounty after a 3-kill streak (takes 25% more damage, deals 25% less).
 */
export const SIMULATION_VERSION = 6 as const;

export type SimulationVersion = typeof SIMULATION_VERSION;
