//! Arena bot history for the admin Arena Bots page: one record per finished
//! match (how the bots adapted) plus the knob values in force and where each
//! one is set. Read-only: nothing here changes bot behaviour.

use crate::dynamic_arena::{ALL_IN_WINDOW_SEC, BotDifficulty, door_push_deficit_factor, door_push_tier_strength, dynamic_arena_tier_config};
use doors_bot_builtin::combat_delay as cd;
use serde::Serialize;
use std::sync::Arc;

/// Matches kept per room (oldest dropped).
pub const HISTORY_CAP: usize = 20;
/// Events kept per match; past this the record says `events_truncated`.
pub const EVENTS_CAP: usize = 160;
/// Where the step rule's "big gap" constants live.
pub const BIG_GAP: f64 = 1.0;
pub const BIG_GAP_STEP_SCALE: f64 = 1.5;

const DYN: &str = "engine/crates/doors-server/src/dynamic_arena.rs";
const CD: &str = "engine/crates/doors-bot-builtin/src/combat_delay.rs";

#[derive(Debug, Clone, Serialize)]
pub struct KnobEntry {
    pub group: &'static str,
    pub name: &'static str,
    pub value: f64,
    pub unit: &'static str,
    /// File and item that holds the value.
    pub set_in: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArenaKnobs {
    pub tier: &'static str,
    /// Where this room's tier comes from.
    pub tier_set_in: &'static str,
    pub entries: Vec<KnobEntry>,
}

pub const fn tier_name(d: BotDifficulty) -> &'static str {
    match d {
        BotDifficulty::Easy => "easy",
        BotDifficulty::Medium => "medium",
        BotDifficulty::Hard => "hard",
    }
}

/// The tier is the mode id for official arenas; anything else is a community
/// server that sets `bots.difficulty` itself.
pub fn tier_source(mode_id: &str) -> &'static str {
    match mode_id.trim() {
        "easy" | "medium" | "hard" => {
            "official mode id -> BotDifficulty::for_official_mode (engine/crates/doors-server/src/config.rs)"
        }
        _ => "community server config: bots.difficulty (engine/crates/doors-server/src/community/mod.rs)",
    }
}

pub fn knobs_for(difficulty: BotDifficulty, mode_id: &str) -> ArenaKnobs {
    let t = dynamic_arena_tier_config(difficulty);
    let tier = tier_name(difficulty);
    let tier_fn = format!("{DYN} · dynamic_arena_tier_config({tier})");
    let k = |group, name, value, unit, set_in: &str| KnobEntry {
        group,
        name,
        value,
        unit,
        set_in: set_in.to_owned(),
    };
    let entries = vec![
        k("delay step", "min delay", t.min_combat_delay_ms, "ms", &tier_fn),
        k("delay step", "max delay", t.max_combat_delay_ms, "ms", &tier_fn),
        k("delay step", "step up (per bot spawn)", t.step_up_ms, "ms", &tier_fn),
        k("delay step", "step down (per bot spawn)", t.step_down_ms, "ms", &tier_fn),
        k("delay step", "K/D deadband", t.kd_deadband, "K/D", &tier_fn),
        k("delay step", "min sample (kills + deaths)", t.min_sample_events, "events", &tier_fn),
        k("delay step", "big-gap threshold", BIG_GAP, "K/D", "engine/crates/doors-server/src/arena_log.rs · BIG_GAP"),
        k(
            "delay step",
            "big-gap step multiplier",
            BIG_GAP_STEP_SCALE,
            "x",
            "engine/crates/doors-server/src/arena_log.rs · BIG_GAP_STEP_SCALE",
        ),
        k(
            "door push",
            "tier strength",
            door_push_tier_strength(difficulty),
            "0..1",
            &format!("{DYN} · door_push_tier_strength"),
        ),
        k(
            "door push",
            "factor at -1 door",
            door_push_deficit_factor(-1.0),
            "x",
            &format!("{DYN} · door_push_deficit_factor"),
        ),
        k(
            "door push",
            "factor at -2 doors or worse",
            door_push_deficit_factor(-2.0),
            "x",
            &format!("{DYN} · door_push_deficit_factor"),
        ),
        k(
            "door push",
            "all-in window (trailing, every bot captures, max push)",
            f64::from(ALL_IN_WINDOW_SEC),
            "s",
            &format!("{DYN} · ALL_IN_WINDOW_SEC"),
        ),
        k(
            "door push",
            "fire-on-move radius (pushed capture bot keeps walking at the door)",
            doors_bot_builtin::thoughts::target_enemy::PUSH_FIRE_ON_MOVE_DOOR_RADIUS,
            "m",
            "engine/crates/doors-bot-builtin/src/thoughts/target_enemy.rs · PUSH_FIRE_ON_MOVE_DOOR_RADIUS",
        ),
        k("delay -> bot", "first-shot reaction", cd::REACTION_FACTOR, "x delay", CD),
        k("delay -> bot", "look reaction", cd::LOOK_REACTION_FACTOR, "x delay", CD),
        k("delay -> bot", "shot interval", cd::SHOT_INTERVAL_FACTOR, "x delay", CD),
        k("delay -> bot", "click settle", cd::CLICK_SETTLE_FACTOR, "x delay", CD),
        k("delay -> bot", "aim slow divisor", cd::AIM_SLOW_DIVISOR_MS, "ms", CD),
        k("delay -> bot", "aim slow max scale", cd::AIM_SLOW_MAX_SCALE, "x", CD),
        k("delay -> bot", "turn cap divisor", cd::SLEW_DIVISOR_MS, "ms", CD),
        k("delay -> bot", "turn cap min", cd::SLEW_MIN_RAD_PER_SEC, "rad/s", CD),
        k("delay -> bot", "turn cap max", cd::SLEW_MAX_RAD_PER_SEC, "rad/s", CD),
    ];
    ArenaKnobs { tier, tier_set_in: tier_source(mode_id), entries }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct RoleCounts {
    pub capture: u32,
    pub defend: u32,
    pub slay: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArenaEvent {
    /// A bot spawn compared the team's bots with the enemy humans' K/D.
    /// `reason` is `up` (bots too good) or `down`; `before == after` means the
    /// delay was already at its bound.
    DelayStep {
        tick: u32,
        t_sec: f64,
        team: &'static str,
        before_ms: f64,
        after_ms: f64,
        bot_kd: f64,
        human_kd: f64,
        gap: f64,
        reason: &'static str,
    },
    /// Door score or roster changed and the roles were reallocated.
    Roles {
        tick: u32,
        t_sec: f64,
        score_a: f64,
        score_b: f64,
        a: RoleCounts,
        b: RoleCounts,
        door_push_a: f64,
        door_push_b: f64,
        /// Trailing in the last `ALL_IN_WINDOW_SEC`: every bot captures.
        all_in_a: bool,
        all_in_b: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TeamSummary {
    pub humans: u32,
    pub bots: u32,
    /// Top-two average K/D of the humans / bots on this team.
    pub human_kd: Option<f64>,
    pub bot_kd: Option<f64>,
    pub delay_ms: f64,
    pub peak_delay_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchRecord {
    pub match_id: String,
    pub map: String,
    pub tier: &'static str,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub duration_sec: f64,
    /// `live`, `A`, `B`, `draw`, `voided` or `interrupted`.
    pub outcome: &'static str,
    /// `humans`, `bots` or `draw` when exactly one team has humans; else null.
    pub human_result: Option<&'static str>,
    pub score_a: f64,
    pub score_b: f64,
    pub team_a: TeamSummary,
    pub team_b: TeamSummary,
    pub knobs: ArenaKnobs,
    pub events: Vec<ArenaEvent>,
    pub events_truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArenaStatus {
    pub mode_id: String,
    pub tier: &'static str,
    /// The match in progress, if any.
    pub live: Option<MatchRecord>,
    /// Newest first. Shared so a status refresh does not copy it.
    #[serde(serialize_with = "ser_arc")]
    pub history: Arc<Vec<MatchRecord>>,
}

fn ser_arc<S: serde::Serializer, T: Serialize>(v: &Arc<T>, s: S) -> Result<S::Ok, S::Error> {
    v.as_ref().serialize(s)
}

/// Outcome of a finished match.
pub fn outcome_for(score_a: f64, score_b: f64, voided: bool) -> &'static str {
    if voided {
        "voided"
    } else if score_a > score_b {
        "A"
    } else if score_b > score_a {
        "B"
    } else {
        "draw"
    }
}

/// Did the humans or the bots win? Only defined when humans sit on one team.
pub fn human_result_for(a: &TeamSummary, b: &TeamSummary, outcome: &str) -> Option<&'static str> {
    let human_team = match (a.humans > 0, b.humans > 0) {
        (true, false) => "A",
        (false, true) => "B",
        _ => return None,
    };
    match outcome {
        "A" | "B" => Some(if outcome == human_team { "humans" } else { "bots" }),
        "draw" => Some("draw"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knobs_name_their_home() {
        let k = knobs_for(BotDifficulty::Hard, "hard");
        assert_eq!(k.tier, "hard");
        assert!(k.tier_set_in.contains("for_official_mode"));
        let max = k.entries.iter().find(|e| e.name == "max delay").unwrap();
        assert_eq!(max.value, 300.0);
        assert!(max.set_in.contains("dynamic_arena_tier_config(hard)"));
        assert!(knobs_for(BotDifficulty::Easy, "my-server").tier_set_in.contains("community"));
        assert!(k.entries.iter().all(|e| !e.set_in.is_empty()));
    }

    #[test]
    fn outcomes() {
        assert_eq!(outcome_for(2.0, 1.0, false), "A");
        assert_eq!(outcome_for(1.0, 1.0, false), "draw");
        assert_eq!(outcome_for(3.0, 1.0, true), "voided");
        let humans = TeamSummary { humans: 2, ..Default::default() };
        let none = TeamSummary::default();
        assert_eq!(human_result_for(&humans, &none, "A"), Some("humans"));
        assert_eq!(human_result_for(&humans, &none, "B"), Some("bots"));
        assert_eq!(human_result_for(&humans, &humans, "A"), None);
    }
}
