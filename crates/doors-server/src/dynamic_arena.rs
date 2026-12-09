//! Port of `server-community/bots/dynamicArenaDifficulty.ts`: the per-match
//! dynamic difficulty and door-objective allocator for Arena bots.
//!
//! Applies to every team bot (fill, balance, pool) in Arena modes, the same
//! for both teams. Grey agents are left out.
//!
//! - Combat delay (`combatDelayMs`): per-team slowdown, stepped on each team
//!   bot spawn by comparing the team's top-2 bot K/D with the enemy humans'.
//! - Objective directive: per-bot `capture` / `defend` / `slay` from the door
//!   lead, always at least one capturer.
//! - Door push (0..1 per team): tier strength times door deficit.
//! - Capture picks rank alive bots nearest the enemy door, re-ranked on the
//!   doors-open edge.

pub use crate::config::BotDifficulty;
use doors_bot_protocol::ObjectiveDirective;
use doors_math::distance2;
use doors_net::js_round;
use doors_sim::{EntityRole, Player, Team};
use doors_world::{DoorsMap, TeamSide, Vec2, door_segment};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicArenaTierConfig {
    pub min_combat_delay_ms: f64,
    pub max_combat_delay_ms: f64,
    pub step_up_ms: f64,
    pub step_down_ms: f64,
    pub kd_deadband: f64,
    /// Minimum combined kills + deaths on the benchmarked humans and bots.
    pub min_sample_events: f64,
}

pub const fn dynamic_arena_tier_config(difficulty: BotDifficulty) -> DynamicArenaTierConfig {
    match difficulty {
        BotDifficulty::Easy => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 900.0,
            step_up_ms: 45.0,
            step_down_ms: 25.0,
            kd_deadband: 0.1,
            min_sample_events: 4.0,
        },
        BotDifficulty::Medium => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 600.0,
            step_up_ms: 30.0,
            step_down_ms: 25.0,
            kd_deadband: 0.15,
            min_sample_events: 4.0,
        },
        BotDifficulty::Hard => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 300.0,
            step_up_ms: 15.0,
            step_down_ms: 20.0,
            kd_deadband: 0.25,
            min_sample_events: 4.0,
        },
    }
}

/// `DOOR_PUSH_TIER_STRENGTH`.
pub const fn door_push_tier_strength(difficulty: BotDifficulty) -> f64 {
    match difficulty {
        BotDifficulty::Easy => 0.3,
        BotDifficulty::Medium => 0.65,
        BotDifficulty::Hard => 1.0,
    }
}

/// Share of tier strength by deficit: -1 door is 0.6, -2 or worse is 1.
pub fn door_push_deficit_factor(door_diff: f64) -> f64 {
    if !door_diff.is_finite() || door_diff >= 0.0 {
        return 0.0;
    }
    if door_diff <= -2.0 { 1.0 } else { 0.6 }
}

/// Trailing door push (0..1) for a team at `door_diff = own - enemy`.
pub fn door_push_for(door_diff: f64, difficulty: BotDifficulty) -> f64 {
    door_push_tier_strength(difficulty) * door_push_deficit_factor(door_diff)
}

/// One roster row (`DynamicArenaPlayerInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct ArenaPlayer {
    pub id: String,
    pub team: Team,
    pub is_bot: bool,
    pub is_agent: bool,
    pub kills: f64,
    pub deaths: f64,
    pub spawned_at_tick: u32,
    /// `None` = no pose (ranked after posed bots).
    pub alive: Option<bool>,
    pub x: Option<f64>,
    pub z: Option<f64>,
}

impl ArenaPlayer {
    pub fn from_player(p: &Player) -> Self {
        Self {
            id: p.id.clone(),
            team: p.team,
            is_bot: p.role != EntityRole::Human,
            is_agent: p.role == EntityRole::Agent,
            kills: f64::from(p.kills),
            deaths: f64::from(p.deaths),
            spawned_at_tick: p.spawned_at_tick,
            alive: Some(p.alive),
            x: Some(p.move_state.x),
            z: Some(p.move_state.z),
        }
    }
}

/// Capture order: alive first, then nearest the enemy door, then id. Bots
/// without a pose sort after posed ones.
pub fn rank_capture_candidates(bots: &[&ArenaPlayer], enemy_door: Option<Vec2>) -> Vec<String> {
    let mut keyed: Vec<(&str, u8, f64)> = bots
        .iter()
        .map(|b| {
            let d2 = match (enemy_door, b.x, b.z) {
                (Some(door), Some(x), Some(z)) if x.is_finite() && z.is_finite() => {
                    (x - door.x).powi(2) + (z - door.z).powi(2)
                }
                _ => f64::INFINITY,
            };
            (b.id.as_str(), u8::from(b.alive == Some(false)), d2)
        })
        .collect();
    // Stable, like `Array.prototype.sort`.
    keyed.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| {
                if a.2 == b.2 {
                    std::cmp::Ordering::Equal
                } else if a.2 < b.2 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            })
            .then_with(|| a.0.cmp(b.0))
    });
    keyed.into_iter().map(|k| k.0.to_owned()).collect()
}

/// Safe non-negative K/D: negative kills clamp to 0, deaths floor at 1.
pub fn compute_player_kd(kills: f64, deaths: f64) -> f64 {
    let k = if kills.is_finite() && kills > 0.0 { kills } else { 0.0 };
    let d = if deaths.is_finite() && deaths > 1.0 { deaths } else { 1.0 };
    k / d
}

/// Average K/D of the single player, or of the top two. `None` when empty.
pub fn top_two_average_kd(players: &[&ArenaPlayer]) -> Option<f64> {
    if players.is_empty() {
        return None;
    }
    let mut best1 = -1.0;
    let mut best2 = -1.0;
    for p in players {
        let kd = compute_player_kd(p.kills, p.deaths);
        if kd >= best1 {
            best2 = best1;
            best1 = kd;
        } else if kd > best2 {
            best2 = kd;
        }
    }
    Some(if players.len() == 1 { best1 } else { (best1 + best2) * 0.5 })
}

fn clamp_delay(v: f64, tier: &DynamicArenaTierConfig) -> f64 {
    // `Math.min(max, Math.max(min, v))`.
    doors_math::min(tier.max_combat_delay_ms, doors_math::max(tier.min_combat_delay_ms, v))
}

/// Step a team's combat slowdown (ms) on one bot spawn.
pub fn step_combat_delay_ms(
    current_ms: f64,
    bot_top_kd: f64,
    human_top_kd: f64,
    tier: &DynamicArenaTierConfig,
) -> f64 {
    let cur = if current_ms.is_finite() { current_ms } else { 0.0 };
    let gap = bot_top_kd - human_top_kd;
    if gap > tier.kd_deadband {
        let scale = if gap > 1.0 { 1.5 } else { 1.0 };
        return clamp_delay(cur + js_round(tier.step_up_ms * scale), tier);
    }
    if gap < -tier.kd_deadband {
        return clamp_delay(cur - tier.step_down_ms, tier);
    }
    clamp_delay(cur, tier)
}

/// How many of a team's `bot_count` bots go for the enemy door. At least 1
/// when there is a bot.
pub fn capture_bot_count_for(bot_count: usize, door_diff: f64, difficulty: BotDifficulty) -> usize {
    if bot_count == 0 {
        return 0;
    }
    if bot_count == 1 {
        return 1;
    }
    let n = bot_count as f64;
    let desired = match difficulty {
        BotDifficulty::Easy => {
            if door_diff <= -2.0 {
                (n * 0.75).ceil()
            } else if door_diff == -1.0 {
                (n * 0.5).ceil()
            } else {
                1.0
            }
        }
        BotDifficulty::Medium => {
            if door_diff <= -2.0 {
                n
            } else if door_diff == -1.0 {
                (n * 0.75).ceil()
            } else if door_diff == 0.0 {
                (n * 0.5).floor()
            } else {
                1.0
            }
        }
        BotDifficulty::Hard => {
            if door_diff <= -1.0 {
                n
            } else if door_diff == 0.0 {
                (n * 0.67).ceil()
            } else if door_diff == 1.0 {
                (n * 0.5).floor()
            } else {
                1.0
            }
        }
    };
    (desired as usize).clamp(1, bot_count)
}

/// Allocate `capture` / `defend` / `slay` across a team's bots. Ids sort so
/// roles do not thrash; `capture_order` (when given) picks the capturers.
pub fn compute_team_objective_directives(
    team_bot_ids: &[String],
    door_diff: f64,
    difficulty: BotDifficulty,
    capture_order: Option<&[String]>,
) -> Vec<(String, ObjectiveDirective)> {
    if team_bot_ids.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<String> = team_bot_ids.to_vec();
    sorted.sort();
    if let Some(order) = capture_order.filter(|o| !o.is_empty()) {
        let members: HashSet<&str> = sorted.iter().map(String::as_str).collect();
        let take = capture_bot_count_for(sorted.len(), door_diff, difficulty);
        let mut head: Vec<String> = Vec::new();
        for id in order {
            if head.len() >= take {
                break;
            }
            if members.contains(id.as_str()) && !head.contains(id) {
                head.push(id.clone());
            }
        }
        let rest: Vec<String> = sorted.iter().filter(|id| !head.contains(id)).cloned().collect();
        head.extend(rest);
        sorted = head;
    }
    let n = sorted.len();
    let capture_count = capture_bot_count_for(n, door_diff, difficulty);
    let remaining = n - capture_count;

    let mut defend_count = 0;
    if remaining > 0 {
        if door_diff < 0.0 {
            // Trailing: non-capturers defend home.
            defend_count = remaining;
        } else if (difficulty == BotDifficulty::Easy && door_diff >= 1.0)
            || (difficulty == BotDifficulty::Medium && door_diff >= 2.0)
        {
            // Clear lead: one defender when there are 2+ extras, rest slay.
            defend_count = if remaining >= 2 { 1 } else { 0 };
        } else if difficulty == BotDifficulty::Hard && door_diff == 0.0 {
            // Terminal tied: extras guard home.
            defend_count = remaining;
        } else {
            defend_count = (remaining as f64 * 0.5).ceil() as usize;
        }
    }

    sorted
        .into_iter()
        .enumerate()
        .map(|(i, id)| {
            let dir = if i < capture_count {
                ObjectiveDirective::Capture
            } else if i < capture_count + defend_count {
                ObjectiveDirective::Defend
            } else {
                ObjectiveDirective::Slay
            };
            (id, dir)
        })
        .collect()
}

/// `enemyDoorTarget` from `server-community/bots/helpers/nav.ts` (the server
/// helper: the sim's door segment, `dx / len`).
pub fn enemy_door_target(map: &DoorsMap, team: Team) -> Vec2 {
    let side: TeamSide = match team {
        Team::A => map.team_b,
        Team::B => map.team_a,
    };
    const DOOR_NAV_INSET: f64 = 0.28;
    let [d0, d1] = door_segment(map.bounds, side);
    let mid = Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5);
    let b = map.bounds;
    let center = Vec2::new((b.min_x + b.max_x) * 0.5, (b.min_z + b.max_z) * 0.5);
    let dx = center.x - mid.x;
    let dz = center.z - mid.z;
    let len = distance2(dx, dz);
    let len = if len == 0.0 || len.is_nan() { 1.0 } else { len };
    Vec2::new(mid.x + (dx / len) * DOOR_NAV_INSET, mid.z + (dz / len) * DOOR_NAV_INSET)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PerTeam {
    a: f64,
    b: f64,
}

impl PerTeam {
    fn get(&self, team: Team) -> f64 {
        match team {
            Team::A => self.a,
            Team::B => self.b,
        }
    }

    fn set(&mut self, team: Team, v: f64) {
        match team {
            Team::A => self.a = v,
            Team::B => self.b = v,
        }
    }
}

/// Stateful per-match director (`DynamicArenaDirector`).
#[derive(Debug, Clone)]
pub struct DynamicArenaDirector {
    difficulty: BotDifficulty,
    combat_delay_ms: PerTeam,
    last_spawn_tick_by_bot: HashMap<String, u32>,
    directives_by_bot: HashMap<String, ObjectiveDirective>,
    last_score_a: f64,
    last_score_b: f64,
    last_roster_key: String,
    door_push: PerTeam,
    last_doors_open: bool,
}

impl DynamicArenaDirector {
    pub fn new(difficulty: BotDifficulty) -> Self {
        Self {
            difficulty,
            combat_delay_ms: PerTeam::default(),
            last_spawn_tick_by_bot: HashMap::new(),
            directives_by_bot: HashMap::new(),
            last_score_a: f64::NAN,
            last_score_b: f64::NAN,
            last_roster_key: String::new(),
            door_push: PerTeam::default(),
            last_doors_open: false,
        }
    }

    pub fn difficulty(&self) -> BotDifficulty {
        self.difficulty
    }

    pub fn set_difficulty(&mut self, difficulty: BotDifficulty) {
        if self.difficulty == difficulty {
            return;
        }
        self.difficulty = difficulty;
        let tier = dynamic_arena_tier_config(difficulty);
        self.combat_delay_ms.a = clamp_delay(self.combat_delay_ms.a, &tier);
        self.combat_delay_ms.b = clamp_delay(self.combat_delay_ms.b, &tier);
        // Recompute objectives next tick on the new tier curve.
        self.last_roster_key.clear();
    }

    /// Back to baseline: no delay, fresh spawns (every new match).
    pub fn reset(&mut self) {
        *self = Self::new(self.difficulty);
    }

    pub fn door_push(&self, team: Team) -> f64 {
        self.door_push.get(team)
    }

    pub fn combat_delay_ms(&self, team: Team) -> f64 {
        self.combat_delay_ms.get(team)
    }

    pub fn directive(&self, bot_id: &str) -> Option<ObjectiveDirective> {
        self.directives_by_bot.get(bot_id).copied()
    }

    /// Observe the roster and team scores once per think frame.
    pub fn on_tick(
        &mut self,
        players: &[ArenaPlayer],
        score_a: f64,
        score_b: f64,
        match_over: bool,
        doors_open: bool,
        enemy_doors: Option<(Vec2, Vec2)>,
    ) {
        if match_over {
            return;
        }
        let doors_opened = doors_open && !self.last_doors_open;
        self.last_doors_open = doors_open;

        let mut live: HashSet<&str> = HashSet::new();
        let mut team_a: Vec<String> = Vec::new();
        let mut team_b: Vec<String> = Vec::new();
        for p in players {
            if !p.is_bot || p.is_agent {
                continue;
            }
            live.insert(p.id.as_str());
            match p.team {
                Team::A => team_a.push(p.id.clone()),
                Team::B => team_b.push(p.id.clone()),
            }
            let spawned = match self.last_spawn_tick_by_bot.get(&p.id) {
                None => true,
                Some(&prev) => prev != p.spawned_at_tick,
            };
            if spawned {
                self.last_spawn_tick_by_bot.insert(p.id.clone(), p.spawned_at_tick);
                // A join or respawn past tick 0 nudges the team's delay.
                if p.spawned_at_tick > 0 {
                    self.adjust_for_team(p.team, players);
                }
            }
        }
        self.last_spawn_tick_by_bot.retain(|id, _| live.contains(id.as_str()));

        team_a.sort();
        team_b.sort();
        let roster_key = format!("A:{}|B:{}", team_a.join(","), team_b.join(","));
        // `!==` on numbers: NaN (the reset value) never equals.
        #[allow(clippy::float_cmp)]
        let scores_changed = score_a != self.last_score_a || score_b != self.last_score_b;
        if !(doors_opened || roster_key != self.last_roster_key || scores_changed) {
            return;
        }
        self.last_roster_key = roster_key;
        self.last_score_a = score_a;
        self.last_score_b = score_b;
        self.directives_by_bot.clear();
        self.door_push.a = door_push_for(score_a - score_b, self.difficulty);
        self.door_push.b = door_push_for(score_b - score_a, self.difficulty);
        let bots_of = |team: Team| -> Vec<&ArenaPlayer> {
            players.iter().filter(|p| p.is_bot && !p.is_agent && p.team == team).collect()
        };
        let teams = [
            (&team_a, score_a - score_b, bots_of(Team::A), enemy_doors.map(|d| d.0)),
            (&team_b, score_b - score_a, bots_of(Team::B), enemy_doors.map(|d| d.1)),
        ];
        for (ids, diff, bots, door) in teams {
            let order = rank_capture_candidates(&bots, door);
            for (id, dir) in compute_team_objective_directives(ids, diff, self.difficulty, Some(&order)) {
                self.directives_by_bot.insert(id, dir);
            }
        }
    }

    fn adjust_for_team(&mut self, bot_team: Team, players: &[ArenaPlayer]) {
        let enemy_team = match bot_team {
            Team::A => Team::B,
            Team::B => Team::A,
        };
        let mut enemy_humans: Vec<&ArenaPlayer> = Vec::new();
        let mut team_bots: Vec<&ArenaPlayer> = Vec::new();
        let mut sample_events = 0.0;
        for p in players {
            if p.is_agent {
                continue;
            }
            if !p.is_bot && p.team == enemy_team {
                enemy_humans.push(p);
            } else if p.is_bot && p.team == bot_team {
                team_bots.push(p);
            } else {
                continue;
            }
            sample_events += doors_math::max(0.0, p.kills) + doors_math::max(0.0, p.deaths);
        }
        let (Some(human_kd), Some(bot_kd)) =
            (top_two_average_kd(&enemy_humans), top_two_average_kd(&team_bots))
        else {
            return;
        };
        let tier = dynamic_arena_tier_config(self.difficulty);
        if sample_events < tier.min_sample_events {
            return;
        }
        let next = step_combat_delay_ms(self.combat_delay_ms.get(bot_team), bot_kd, human_kd, &tier);
        self.combat_delay_ms.set(bot_team, next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, team: Team, is_bot: bool, kills: f64, deaths: f64, spawned: u32) -> ArenaPlayer {
        ArenaPlayer {
            id: id.into(),
            team,
            is_bot,
            is_agent: false,
            kills,
            deaths,
            spawned_at_tick: spawned,
            alive: None,
            x: None,
            z: None,
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn roles(out: &[(String, ObjectiveDirective)]) -> Vec<(&str, ObjectiveDirective)> {
        out.iter().map(|(id, d)| (id.as_str(), *d)).collect()
    }

    use ObjectiveDirective::{Capture, Defend, Slay};

    #[test]
    fn kd_is_safe() {
        assert_eq!(compute_player_kd(5.0, 0.0), 5.0);
        assert_eq!(compute_player_kd(-3.0, 2.0), 0.0);
        assert_eq!(compute_player_kd(6.0, 3.0), 2.0);
        assert_eq!(compute_player_kd(f64::NAN, f64::NAN), 0.0);
    }

    #[test]
    fn top_two_average() {
        let a = row("a", Team::A, true, 4.0, 1.0, 0);
        let b = row("b", Team::A, true, 2.0, 1.0, 0);
        let c = row("c", Team::A, true, 0.0, 1.0, 0);
        assert_eq!(top_two_average_kd(&[]), None);
        assert_eq!(top_two_average_kd(&[&c]), Some(0.0));
        assert_eq!(top_two_average_kd(&[&c, &a, &b]), Some(3.0));
    }

    #[test]
    fn step_delay_up_down_and_clamp() {
        let easy = dynamic_arena_tier_config(BotDifficulty::Easy);
        assert_eq!(step_combat_delay_ms(0.0, 2.0, 1.5, &easy), 45.0);
        // Gap over 1 scales the step by 1.5 (rounded).
        assert_eq!(step_combat_delay_ms(0.0, 3.0, 1.0, &easy), 68.0);
        assert_eq!(step_combat_delay_ms(100.0, 1.0, 2.0, &easy), 75.0);
        assert_eq!(step_combat_delay_ms(10.0, 1.0, 2.0, &easy), 0.0);
        assert_eq!(step_combat_delay_ms(890.0, 3.0, 0.0, &easy), 900.0);
        // Inside the deadband nothing moves.
        assert_eq!(step_combat_delay_ms(50.0, 1.05, 1.0, &easy), 50.0);
        let hard = dynamic_arena_tier_config(BotDifficulty::Hard);
        assert_eq!(step_combat_delay_ms(0.0, 2.0, 1.0, &hard), 15.0);
        assert_eq!(step_combat_delay_ms(f64::NAN, 1.0, 1.0, &hard), 0.0);
    }

    #[test]
    fn capture_counts_by_tier() {
        use BotDifficulty::{Easy, Hard, Medium};
        assert_eq!(capture_bot_count_for(0, 0.0, Hard), 0);
        assert_eq!(capture_bot_count_for(1, 5.0, Easy), 1);
        assert_eq!(capture_bot_count_for(4, -2.0, Easy), 3);
        assert_eq!(capture_bot_count_for(4, -1.0, Easy), 2);
        assert_eq!(capture_bot_count_for(4, 0.0, Easy), 1);
        assert_eq!(capture_bot_count_for(4, -2.0, Medium), 4);
        assert_eq!(capture_bot_count_for(4, -1.0, Medium), 3);
        assert_eq!(capture_bot_count_for(4, 0.0, Medium), 2);
        assert_eq!(capture_bot_count_for(3, 0.0, Medium), 1);
        assert_eq!(capture_bot_count_for(4, 1.0, Medium), 1);
        assert_eq!(capture_bot_count_for(4, -1.0, Hard), 4);
        assert_eq!(capture_bot_count_for(4, 0.0, Hard), 3);
        assert_eq!(capture_bot_count_for(4, 1.0, Hard), 2);
        assert_eq!(capture_bot_count_for(4, 2.0, Hard), 1);
    }

    #[test]
    fn directives_split_capture_defend_slay() {
        let team = ids(&["d", "b", "a", "c"]);
        // Medium tied: 2 capture, then a 50/50 split of the other 2.
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Medium, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Defend), ("d", Slay)]);
        // Trailing: every non-capturer defends.
        let out = compute_team_objective_directives(&team, -1.0, BotDifficulty::Easy, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Defend), ("d", Defend)]);
        // Easy clear lead: one defender, the rest slay.
        let out = compute_team_objective_directives(&team, 1.0, BotDifficulty::Easy, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Defend), ("c", Slay), ("d", Slay)]);
        // Hard tied: extras guard home.
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Hard, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Capture), ("d", Defend)]);
    }

    #[test]
    fn capture_order_picks_the_capturers() {
        let team = ids(&["a", "b", "c", "d"]);
        let order = ids(&["d", "x", "c", "a"]);
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Medium, Some(&order));
        assert_eq!(roles(&out), [("d", Capture), ("c", Capture), ("a", Defend), ("b", Slay)]);
    }

    #[test]
    fn rank_puts_alive_and_near_first() {
        let mut near = row("near", Team::A, true, 0.0, 0.0, 0);
        near.alive = Some(true);
        near.x = Some(1.0);
        near.z = Some(0.0);
        let mut far = near.clone();
        far.id = "far".into();
        far.x = Some(9.0);
        let mut dead = near.clone();
        dead.id = "dead".into();
        dead.alive = Some(false);
        let unposed = row("aaa", Team::A, true, 0.0, 0.0, 0);
        let door = Some(Vec2::new(0.0, 0.0));
        assert_eq!(
            rank_capture_candidates(&[&dead, &unposed, &far, &near], door),
            ids(&["near", "far", "aaa", "dead"])
        );
    }

    #[test]
    fn door_push_by_deficit() {
        assert_eq!(door_push_for(0.0, BotDifficulty::Hard), 0.0);
        assert_eq!(door_push_for(-1.0, BotDifficulty::Hard), 0.6);
        assert_eq!(door_push_for(-3.0, BotDifficulty::Medium), 0.65);
        assert!((door_push_for(-1.0, BotDifficulty::Easy) - 0.18).abs() < 1e-12);
    }

    #[test]
    fn director_steps_on_respawn_and_resets() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        let human = row("h", Team::B, false, 1.0, 4.0, 0);
        let mut bot = row("bot:1", Team::A, true, 4.0, 1.0, 0);
        let mut agent = row("agent1", Team::A, true, 9.0, 0.0, 5);
        agent.is_agent = true;
        d.on_tick(&[bot.clone(), human.clone(), agent.clone()], 0.0, 0.0, false, false, None);
        // First sighting at tick 0 is not a spawn nudge.
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
        assert_eq!(d.directive("bot:1"), Some(Capture));
        assert_eq!(d.directive("agent1"), None);

        bot.spawned_at_tick = 300;
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 0.0, false, false, None);
        // Bot K/D 4 vs human 0.25: gap > 1 so 45 * 1.5 rounds to 68.
        assert_eq!(d.combat_delay_ms(Team::A), 68.0);
        assert_eq!(d.combat_delay_ms(Team::B), 0.0);

        // Trailing by two doors: team A pushes.
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 2.0, false, false, None);
        assert_eq!(d.door_push(Team::A), 0.3);
        assert_eq!(d.door_push(Team::B), 0.0);

        // A finished match freezes everything.
        bot.spawned_at_tick = 600;
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 2.0, true, false, None);
        assert_eq!(d.combat_delay_ms(Team::A), 68.0);

        d.reset();
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
        assert_eq!(d.door_push(Team::A), 0.0);
        assert_eq!(d.directive("bot:1"), None);
    }

    #[test]
    fn too_few_events_do_not_step() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        let human = row("h", Team::B, false, 0.0, 1.0, 0);
        let bot = row("bot:1", Team::A, true, 2.0, 0.0, 30);
        d.on_tick(&[bot, human], 0.0, 0.0, false, false, None);
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
    }

    #[test]
    fn set_difficulty_clamps_delay() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        d.combat_delay_ms.a = 800.0;
        d.set_difficulty(BotDifficulty::Hard);
        assert_eq!(d.combat_delay_ms(Team::A), 300.0);
    }

    #[test]
    fn tiers_follow_the_official_modes() {
        assert_eq!(BotDifficulty::default().agent_profile(), "agent-easy");
        assert_eq!(BotDifficulty::for_official_mode("medium"), BotDifficulty::Medium);
        assert_eq!(BotDifficulty::for_official_mode("hard").agent_profile(), "agent-hard");
        assert_eq!(BotDifficulty::for_official_mode("ranked"), BotDifficulty::Hard);
        for mode in ["easy", "raid", "zombots", "community", ""] {
            assert_eq!(BotDifficulty::for_official_mode(mode), BotDifficulty::Easy, "{mode}");
        }
    }
}
