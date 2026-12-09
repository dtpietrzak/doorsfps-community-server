//! Started as a port of `thoughts/useSkills`; the triggers here are now more
//! eager than the TS ones, and Self Heal has a door rule.

use super::ThinkCtx;
use crate::player::{Player, player_can_activate_ability};
use crate::state::BotBrainState;
use crate::view::Ready;
use doors_bot_protocol::BotTeam;
use doors_math::clamp01;
use doors_sim::skills::SkillId;

const MAX_HEALTH: f64 = 100.0;
const SKILL_HURT_HP: f64 = 70.0;
const SKILL_LOSING_HP: f64 = 50.0;
const SKILL_ONESHOT_RANGE: f64 = 25.0;
/// Distance to an open enemy door that counts as going for the capture. The
/// capture refills charges, so any missing health is worth a Self Heal here.
const SKILL_DOOR_HEAL_RANGE: f64 = 4.0;
/// Distance to an open enemy door at which Glitch covers the run in.
const SKILL_DOOR_GLITCH_RANGE: f64 = 12.0;

fn usable_equipped_skills(me: &Player) -> Vec<SkillId> {
    let mut out: Vec<SkillId> = Vec::new();
    for s in &me.skills {
        if !s.equipped {
            continue;
        }
        let Some(id) = SkillId::parse(&s.id) else { continue };
        if out.contains(&id) || !id.is_activatable() || !player_can_activate_ability(me, id.as_str()) {
            continue;
        }
        out.push(id);
    }
    out
}

struct Situation<'a> {
    usable: &'a [SkillId],
    health: f64,
    /// Within [`SKILL_DOOR_HEAL_RANGE`] of the open enemy door.
    at_door: bool,
    /// Within [`SKILL_DOOR_GLITCH_RANGE`] of the open enemy door.
    near_door: bool,
    /// Self Heal is equipped and charged, even if the bar is busy.
    holds_heal: bool,
    teammate_hurt: bool,
    locked: bool,
    shooting: bool,
    moving: bool,
    sensed_count: usize,
    nearest_sensed_dist: Option<f64>,
    stuck: bool,
}

fn pick_situational_skill(s: &Situation<'_>) -> Option<SkillId> {
    use SkillId::*;
    let has = |id: SkillId| s.usable.contains(&id);
    if s.usable.is_empty() {
        return None;
    }
    let hurt = s.health < SKILL_HURT_HP;
    let losing = s.health < SKILL_LOSING_HP;
    let sensed = s.sensed_count > 0;
    let fighting = s.locked || s.shooting || sensed;
    let close = s.nearest_sensed_dist.is_some_and(|d| d <= SKILL_ONESHOT_RANGE);
    if has(SelfHeal) && (hurt || (s.at_door && s.health < MAX_HEALTH)) {
        return Some(SelfHeal);
    }
    if s.teammate_hurt && has(TeamHeal) {
        return Some(TeamHeal);
    }
    if hurt && sensed && has(ForceField) {
        return Some(ForceField);
    }
    if s.locked && has(Hawkeyes) {
        return Some(Hawkeyes);
    }
    if fighting && has(Bullets) {
        return Some(Bullets);
    }
    if fighting && has(RapidFire) {
        return Some(RapidFire);
    }
    if close && has(OneShot) {
        return Some(OneShot);
    }
    if !s.shooting && (sensed || s.near_door) && has(Glitch) {
        return Some(Glitch);
    }
    if (s.stuck || (losing && sensed)) && has(Rewind) {
        return Some(Rewind);
    }
    // Travel skills hold the shared bar. A hurt bot with a heal in hand
    // keeps it free for the door.
    let saving_bar = s.holds_heal && s.health < MAX_HEALTH;
    if (s.stuck || (s.moving && !fighting && !saving_bar)) && has(Teleport) {
        return Some(Teleport);
    }
    if s.moving && !s.locked && !saving_bar && has(Quick) {
        return Some(Quick);
    }
    None
}

/// `skill_use_chance` is the ctor-normalized value (finite → clamp01, else 0).
pub fn run_use_skills_step(ctx: &ThinkCtx<'_>, mut prior: Ready, bag: &BotBrainState, skill_use_chance: f64) -> Ready {
    if skill_use_chance <= 0.0 {
        return prior;
    }
    let view = ctx.view;
    let me = view.me;
    let usable = usable_equipped_skills(me);
    if usable.is_empty() {
        return prior;
    }
    let moving = prior.input.is_some_and(|i| i.forward || i.backward || i.left || i.right);
    let st = bag.stuck_w_turn_ticks_left;
    let perc = ctx.perception.as_ref();
    let enemy_side = match me.team {
        BotTeam::A => view.map.team_b,
        BotTeam::B => view.map.team_a,
    };
    let door_within = |range: f64| view.doors_open && view.collision.is_in_door_zone(me.x, me.z, enemy_side, range);
    let sit = Situation {
        usable: &usable,
        health: if me.health.is_finite() { me.health } else { MAX_HEALTH },
        at_door: door_within(SKILL_DOOR_HEAL_RANGE),
        near_door: door_within(SKILL_DOOR_GLITCH_RANGE),
        holds_heal: me.skills.iter().any(|s| s.equipped && s.charge > 0.0 && s.id == SkillId::SelfHeal.as_str()),
        teammate_hurt: view
            .players
            .iter()
            .any(|p| p.id != me.id && p.team == me.team && !p.is_agent && p.alive && p.health < SKILL_HURT_HP),
        locked: !bag.target_enemy_id.is_empty(),
        shooting: prior.shoot == Some(true),
        moving,
        sensed_count: perc.map_or(0, |p| p.sensed_hostiles.len()),
        nearest_sensed_dist: perc.and_then(|p| p.nearest_sensed_hostile().map(|h| h.dist)),
        stuck: st.is_finite() && st > 0.0,
    };
    if let Some(skill) = pick_situational_skill(&sit) {
        prior.ability = Some(skill.as_str());
    }
    prior
}

pub fn normalize_skill_use_chance(raw: f64) -> f64 {
    if raw.is_finite() { clamp01(raw) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SkillId::{Quick, SelfHeal};

    fn running(usable: &[SkillId], health: f64) -> Situation<'_> {
        Situation {
            usable,
            health,
            at_door: false,
            near_door: false,
            holds_heal: usable.contains(&SelfHeal),
            teammate_hurt: false,
            locked: false,
            shooting: false,
            moving: true,
            sensed_count: 0,
            nearest_sensed_dist: None,
            stuck: false,
        }
    }

    #[test]
    fn heals_below_seventy_anywhere() {
        assert_eq!(pick_situational_skill(&running(&[SelfHeal], 69.0)), Some(SelfHeal));
        assert_eq!(pick_situational_skill(&running(&[SelfHeal], 70.0)), None);
    }

    #[test]
    fn any_missing_health_heals_at_the_door() {
        let at_door = |health| pick_situational_skill(&Situation { at_door: true, ..running(&[SelfHeal], health) });
        assert_eq!(at_door(99.0), Some(SelfHeal));
        assert_eq!(at_door(100.0), None);
    }

    #[test]
    fn a_held_heal_keeps_the_bar_free_while_hurt() {
        assert_eq!(pick_situational_skill(&running(&[SelfHeal, Quick], 90.0)), None);
        assert_eq!(pick_situational_skill(&running(&[SelfHeal, Quick], 100.0)), Some(Quick));
        assert_eq!(pick_situational_skill(&running(&[Quick], 90.0)), Some(Quick));
    }
}
