//! Per-sim-tick bot apply: TS `bots/pipeline/botInterp.ts`, the normalizers
//! in `botInputAdapter.ts`, and the per-bot half of
//! `BotManager.applyReadyActions`.
//!
//! A think batch is released on its apply tick (`think(T) → apply(T + 9)`,
//! held by the room). Each released decision starts an interp segment. Then
//! every sim tick until the next one:
//!
//! - keys hold from the decision;
//! - look plays the decision's per-sim-tick `look_samples` (the official aim
//!   motor), holding the last, else lerps from the previous look over one bot
//!   period (shortest-path yaw, linear pitch);
//! - shoot / melee / reload / weapon / ability fire only on the segment's
//!   first tick (`combatEdgeDone`);
//! - shots carry `botLagCompStamps(observedTick)`, the think's world tick.
//!
//! A new life or a dead body drops the segment, so a respawn never inherits
//! the previous WASD.

use doors_bot_protocol::{BotInputIntent, BotLookSample, ReadyAction, SIM_TICKS_PER_BOT_TICK};
use doors_sim::{LAG_COMP_INTERP_DEFAULT_MS, SNAPSHOT_EVERY_TICKS, ms_to_rewind_ticks};
use std::collections::BTreeMap;
use std::f64::consts::PI;

const TWO_PI: f64 = 2.0 * PI;

/// Signed shortest yaw delta in (−π, π] (`yawSignedDelta`).
pub fn yaw_signed_delta(from: f64, to: f64) -> f64 {
    let mut d = to - from;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d
}

/// TS `t <= 0 ? 0 : t >= 1 ? 1 : t`; NaN passes through either way.
fn clamp01(t: f64) -> f64 {
    t.clamp(0.0, 1.0)
}

/// Shortest-path yaw lerp (`lerpAngle`).
pub fn lerp_angle(from: f64, to: f64, t: f64) -> f64 {
    from + yaw_signed_delta(from, to) * clamp01(t)
}

/// `lerpPitch`.
pub fn lerp_pitch(from: f64, to: f64, t: f64) -> f64 {
    from + (to - from) * clamp01(t)
}

/// Progress 0…1 through the bot period starting at `start` (`botInterpAlpha`):
/// `(elapsed + 1) / period`, so the period's last sim tick reaches 1.
pub fn interp_alpha(sim_tick: u32, start: u32) -> f64 {
    let period = f64::from(SIM_TICKS_PER_BOT_TICK);
    if sim_tick < start {
        return 0.0;
    }
    (f64::from(sim_tick - start + 1) / period).min(1.0)
}

/// Sample k on the k-th sim tick since release, holding the last
/// (`lookFromSamples`).
pub fn look_from_samples(
    samples: &[BotLookSample],
    sim_tick: u32,
    start: u32,
) -> Option<BotLookSample> {
    if samples.is_empty() {
        return None;
    }
    let elapsed = sim_tick.saturating_sub(start) as usize;
    Some(samples[elapsed.min(samples.len() - 1)])
}

/// `lookFromAction`: the action's input look, else `fallback`.
pub fn look_from_action(action: Option<&ReadyAction>, fallback: BotLookSample) -> BotLookSample {
    match action.and_then(|a| a.input) {
        Some(i) => BotLookSample {
            yaw: i.yaw,
            pitch: i.pitch,
        },
        None => fallback,
    }
}

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

/// `normalizeReadyAction`: finite look (falling back to `look`), crouch
/// beats sprint, samples' non-finite values fall back to the final look and
/// the last sample is pinned to it. Samples are dropped without an input.
pub fn normalize_ready_action(action: &ReadyAction, look: BotLookSample) -> ReadyAction {
    let input = action.input.map(|i| BotInputIntent {
        sprint: !i.crouch && i.sprint,
        yaw: finite_or(i.yaw, look.yaw),
        pitch: finite_or(i.pitch, look.pitch),
        ..i
    });
    let look_samples = match input {
        Some(i) if !action.look_samples.is_empty() => {
            let n = action.look_samples.len();
            let mut out: Vec<BotLookSample> = action.look_samples[..n - 1]
                .iter()
                .map(|s| BotLookSample {
                    yaw: finite_or(s.yaw, i.yaw),
                    pitch: finite_or(s.pitch, i.pitch),
                })
                .collect();
            out.push(BotLookSample {
                yaw: i.yaw,
                pitch: i.pitch,
            });
            out
        }
        _ => Vec::new(),
    };
    ReadyAction {
        input,
        look_samples,
        ..action.clone()
    }
}

/// `botLagCompStamps`: a bot saw the exact world at `observed_tick`, so it
/// claims that tick and the snapshot a client would have needed to render
/// it at the default interp delay.
pub fn bot_lag_comp_stamps(observed_tick: u32) -> (u32, u32) {
    let render =
        observed_tick.saturating_add(ms_to_rewind_ticks(LAG_COMP_INTERP_DEFAULT_MS).max(0) as u32);
    (observed_tick, render - render % SNAPSHOT_EVERY_TICKS)
}

/// One released decision being played out (`BotApplyInterp`).
#[derive(Debug, Clone)]
struct Segment {
    prev: BotLookSample,
    curr: ReadyAction,
    observed_tick: u32,
    start: u32,
    combat_edge_done: bool,
    /// This decision halts a moving body and shoots. Spread reads the input
    /// the body last moved with, so the shot waits a tick for the halt.
    stop_shot: bool,
}

/// What the apply pipe runs this sim tick (`buildInterpolatedReadyAction`).
#[derive(Debug, Clone, PartialEq)]
pub struct TickAction {
    pub input: Option<BotInputIntent>,
    pub shoot: bool,
    pub melee: bool,
    pub reload: bool,
    pub weapon: Option<u16>,
    pub ability: Option<String>,
    /// Sim tick of the think's world view, for shot lag-comp stamps.
    pub observed_tick: u32,
}

#[derive(Debug, Clone, Default)]
struct BotApplyState {
    /// `lifeSpawnedAtTick`.
    life: Option<u32>,
    segment: Option<Segment>,
}

/// Per-bot apply state for one room, kept in ascending id order: TS
/// `collectApplyRoster` applies bots and agents sorted by player id, so shot
/// order does not depend on join order.
#[derive(Debug, Default)]
pub struct BotApplier {
    bots: BTreeMap<String, BotApplyState>,
}

impl BotApplier {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget every bot (new map, worker reset).
    pub fn clear(&mut self) {
        self.bots.clear();
    }

    /// Ids with apply state, ascending.
    pub fn ids(&self) -> Vec<String> {
        self.bots.keys().cloned().collect()
    }

    pub fn forget(&mut self, id: &str) {
        self.bots.remove(id);
    }

    /// A decision came due (`sampleTickAction` with a due slot): begin a
    /// segment from the previous target look, or the body's own.
    /// A `None` action is TS's `{ input: null }` slot: no keys, no edges.
    pub fn release(
        &mut self,
        id: &str,
        action: Option<&ReadyAction>,
        spawned_at_tick: u32,
        observed_tick: u32,
        sim_tick: u32,
        body_look: BotLookSample,
    ) {
        let state = self.bots.entry(id.to_owned()).or_default();
        state.sync_life(spawned_at_tick);
        let prev = match &state.segment {
            Some(seg) => look_from_action(Some(&seg.curr), body_look),
            None => body_look,
        };
        let was_walking = state.segment.as_ref().is_some_and(|seg| walks(&seg.curr));
        let empty = ReadyAction::default();
        let curr = normalize_ready_action(action.unwrap_or(&empty), prev);
        let stop_shot = was_walking && curr.shoot == Some(true) && curr.input.is_some() && !walks(&curr);
        state.segment = Some(Segment {
            prev,
            curr,
            observed_tick,
            start: sim_tick,
            combat_edge_done: false,
            stop_shot,
        });
    }

    /// The per-tick preamble of `applyOne`: a new life or a dead body drops
    /// the segment. Returns this tick's action, or `None` to hold (no keys
    /// invented; the sim keeps the last input).
    pub fn sample(
        &mut self,
        id: &str,
        spawned_at_tick: u32,
        alive: bool,
        sim_tick: u32,
    ) -> Option<TickAction> {
        let state = self.bots.get_mut(id)?;
        state.sync_life(spawned_at_tick);
        if !alive {
            state.segment = None;
            return None;
        }
        let seg = state.segment.as_mut()?;
        let curr = &seg.curr;
        let sampled = curr
            .input
            .and_then(|_| look_from_samples(&curr.look_samples, sim_tick, seg.start));
        let (yaw, pitch) = match sampled {
            Some(s) => (s.yaw, s.pitch),
            None => {
                let alpha = interp_alpha(sim_tick, seg.start);
                let to = look_from_action(Some(curr), seg.prev);
                (
                    lerp_angle(seg.prev.yaw, to.yaw, alpha),
                    lerp_pitch(seg.prev.pitch, to.pitch, alpha),
                )
            }
        };
        let edge = !seg.combat_edge_done;
        let fire_edge = if seg.stop_shot { sim_tick == seg.start.wrapping_add(1) } else { edge };
        let out = TickAction {
            input: curr.input.map(|i| BotInputIntent { yaw, pitch, ..i }),
            shoot: fire_edge && curr.shoot == Some(true),
            melee: edge && curr.melee,
            reload: edge && curr.reload == Some(true),
            weapon: if edge { curr.weapon } else { None },
            ability: if edge { curr.ability.clone() } else { None },
            observed_tick: seg.observed_tick,
        };
        seg.combat_edge_done = true;
        Some(out)
    }
}

/// The decision holds a movement key.
fn walks(a: &ReadyAction) -> bool {
    a.input.is_some_and(|i| i.forward || i.backward || i.left || i.right)
}

impl BotApplyState {
    fn sync_life(&mut self, spawned_at_tick: u32) {
        if self.life != Some(spawned_at_tick) {
            if self.life.is_some() {
                self.segment = None;
            }
            self.life = Some(spawned_at_tick);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(yaw: f64, pitch: f64) -> BotLookSample {
        BotLookSample { yaw, pitch }
    }

    fn input(yaw: f64, pitch: f64) -> BotInputIntent {
        BotInputIntent {
            forward: true,
            yaw,
            pitch,
            ..BotInputIntent::default()
        }
    }

    #[test]
    fn yaw_lerp_takes_the_short_way_round() {
        let from = PI - 0.1;
        let to = -PI + 0.1;
        let mid = lerp_angle(from, to, 0.5);
        assert!((mid - PI).abs() < 1e-12, "{mid}");
        assert_eq!(yaw_signed_delta(0.0, PI), PI);
        assert_eq!(yaw_signed_delta(0.0, -PI), PI);
    }

    #[test]
    fn alpha_reaches_one_on_the_periods_last_tick() {
        assert_eq!(interp_alpha(9, 10), 0.0);
        assert_eq!(interp_alpha(10, 10), 1.0 / 3.0);
        assert_eq!(interp_alpha(11, 10), 2.0 / 3.0);
        assert_eq!(interp_alpha(12, 10), 1.0);
        assert_eq!(interp_alpha(20, 10), 1.0);
    }

    #[test]
    fn samples_play_one_per_tick_then_hold_the_last() {
        let mut a = BotApplier::new();
        let action = ReadyAction {
            input: Some(input(0.3, 0.03)),
            look_samples: vec![look(0.1, 0.01), look(0.2, 0.02), look(9.0, 9.0)],
            ..ReadyAction::default()
        };
        a.release("b", Some(&action), 0, 90, 99, look(0.0, 0.0));
        let yaws: Vec<f64> = (99..104)
            .map(|t| a.sample("b", 0, true, t).unwrap().input.unwrap().yaw)
            .collect();
        // The last sample is pinned to the final look.
        assert_eq!(yaws, [0.1, 0.2, 0.3, 0.3, 0.3]);
    }

    #[test]
    fn without_samples_look_lerps_from_the_previous_target() {
        let mut a = BotApplier::new();
        let first = ReadyAction {
            input: Some(input(0.6, 0.0)),
            ..ReadyAction::default()
        };
        a.release("b", Some(&first), 0, 0, 9, look(0.0, 0.3));
        let y: Vec<f64> = (9..12)
            .map(|t| a.sample("b", 0, true, t).unwrap().input.unwrap().yaw)
            .collect();
        assert!(
            (y[0] - 0.2).abs() < 1e-12 && (y[1] - 0.4).abs() < 1e-12 && y[2] == 0.6,
            "{y:?}"
        );
        // The next segment starts from the previous *target*, not the body.
        let second = ReadyAction {
            input: Some(input(0.9, 0.0)),
            ..ReadyAction::default()
        };
        a.release("b", Some(&second), 0, 3, 12, look(-5.0, -5.0));
        let t12 = a.sample("b", 0, true, 12).unwrap().input.unwrap().yaw;
        assert!((t12 - 0.7).abs() < 1e-12, "{t12}");
    }

    #[test]
    fn combat_edges_fire_once_per_segment_and_keys_hold() {
        let mut a = BotApplier::new();
        let action = ReadyAction {
            input: Some(input(0.0, 0.0)),
            shoot: Some(true),
            melee: true,
            reload: Some(true),
            weapon: Some(2),
            ability: Some("quick".into()),
            ..ReadyAction::default()
        };
        a.release("b", Some(&action), 0, 40, 49, look(0.0, 0.0));
        let first = a.sample("b", 0, true, 49).unwrap();
        assert!(first.shoot && first.melee && first.reload);
        assert_eq!(
            (first.weapon, first.ability.as_deref(), first.observed_tick),
            (Some(2), Some("quick"), 40)
        );
        let second = a.sample("b", 0, true, 50).unwrap();
        assert!(!second.shoot && !second.melee && !second.reload);
        assert_eq!((second.weapon, second.ability), (None, None));
        assert!(second.input.unwrap().forward);
    }

    #[test]
    fn death_and_respawn_drop_the_held_segment() {
        let mut a = BotApplier::new();
        let action = ReadyAction {
            input: Some(input(0.0, 0.0)),
            ..ReadyAction::default()
        };
        a.release("b", Some(&action), 0, 0, 9, look(0.0, 0.0));
        assert!(a.sample("b", 0, false, 10).is_none());
        assert!(
            a.sample("b", 0, true, 11).is_none(),
            "dead drops the segment for good"
        );

        a.release("b", Some(&action), 0, 0, 12, look(0.0, 0.0));
        assert!(a.sample("b", 300, true, 13).is_none(), "new life drops it");
        assert!(a.sample("b", 7, true, 14).is_none());
    }

    #[test]
    fn normalize_pins_samples_and_lets_crouch_beat_sprint() {
        let action = ReadyAction {
            input: Some(BotInputIntent {
                crouch: true,
                sprint: true,
                yaw: f64::NAN,
                pitch: 0.5,
                ..BotInputIntent::default()
            }),
            look_samples: vec![look(f64::NAN, 0.1), look(0.0, 0.0)],
            ..ReadyAction::default()
        };
        let n = normalize_ready_action(&action, look(1.0, 2.0));
        let i = n.input.unwrap();
        assert!(!i.sprint && i.crouch);
        assert_eq!((i.yaw, i.pitch), (1.0, 0.5));
        assert_eq!(n.look_samples, vec![look(1.0, 0.1), look(1.0, 0.5)]);
        // No input: samples are dropped.
        let bare = ReadyAction {
            look_samples: vec![look(0.0, 0.0)],
            ..ReadyAction::default()
        };
        assert!(
            normalize_ready_action(&bare, look(0.0, 0.0))
                .look_samples
                .is_empty()
        );
    }

    #[test]
    fn lag_comp_stamps_match_ts() {
        // render = observed + msToRewindTicks(75) = observed + 5 (Math.round(4.5)).
        assert_eq!(bot_lag_comp_stamps(30), (30, 33));
        assert_eq!(bot_lag_comp_stamps(31), (31, 36));
        assert_eq!(bot_lag_comp_stamps(0), (0, 3));
    }
}
