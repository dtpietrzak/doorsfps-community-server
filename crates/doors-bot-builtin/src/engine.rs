//! Port of `engine/engine/batch.ts` (`PersistentBotThinkEngine`): per-pawn slots,
//! one xorshift stream each, an owned MapCollision, and Ready → wire mapping.

use crate::brain::BotBrain as PipelineBrain;
use crate::zombie_brain::{ZombieBrain, ZombieWindowPlanner};
use crate::zombie_window::ZombieWindowNav;
use crate::hooks::{BrainHooks, PublicHooks};
use crate::player::Player;
use crate::rng::{BotRng, normalize_seed};
use crate::state::BotBrainState;
use crate::view::{Ready, TeammateCampClaim, WorldView, pole_team};
use doors_bot_protocol::{
    BotBrain, BotDecision, BotDefinition, BotInputIntent, BotLookSample, BotTeam, ReadyAction, ThinkBatchInput,
    ThinkBatchOutput,
};
use doors_world::wall_corners::recompute_wall_corners;
use doors_world::yaw_pole::{YawPoleMap, YawPoleTeam, poles_for_team};
use crate::config::BotBrainConfig;
use doors_world::{MapCollision, OrderedF64Map, Vec2, WindowBody};
use std::sync::Arc;

struct Slot {
    id: String,
    profile: String,
    /// batch.ts `config`: the in-process config the slot was built from. A
    /// different `Arc` (TS: a new object) rebuilds the slot.
    config: Option<Arc<BotBrainConfig>>,
    initial_random_state: u32,
    rng: BotRng,
    state: BotBrainState,
    brain: SlotBrain,
}

/// `createBotBrain`: `ZombieBrain` when the config says `zombie`.
enum SlotBrain {
    Pipeline(Box<PipelineBrain>),
    Zombie(ZombieBrain),
}

struct LoadedMap {
    revision: String,
    collision: MapCollision,
    /// `polesForTeam` for A and B: (wall poles, enemy door poles).
    poles_a: (Vec<Vec2>, Vec<Vec2>),
    poles_b: (Vec<Vec2>, Vec<Vec2>),
    /// batch.ts `navOpenKey`: open sliding-door set baked into the corners.
    /// `None` = the load-time corners (stored, or every door a gap).
    nav_open_key: Option<String>,
    /// batch.ts `zombieWindows`: zombots floor nav, `None` on other maps.
    zombie_windows: Option<ZombieWindowNav>,
}

/// A team's poles as `poles_for_team` returns them: `(wall poles, enemy door poles)`.
type TeamPoles = (Vec<Vec2>, Vec<Vec2>);

fn team_poles(c: &MapCollision) -> (TeamPoles, TeamPoles) {
    let pm = yaw_pole_map(c);
    (poles_for_team(&pm, YawPoleTeam::A), poles_for_team(&pm, YawPoleTeam::B))
}

/// batch.ts `uniqueDoorIds` (first-seen order).
fn unique_door_ids(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// batch.ts `slidingDoorSetKey`.
fn sliding_door_set_key(ids: &[String]) -> String {
    let mut sorted = unique_door_ids(ids);
    // JS default sort compares UTF-16 code units; door ids are ASCII.
    sorted.sort();
    let mut key = sorted.len().to_string();
    for id in &sorted {
        key.push('\0');
        key.push_str(id);
    }
    key
}

pub struct BuiltinBotBrain {
    hooks: Box<dyn BrainHooks>,
    slots: Vec<Slot>,
    map: Option<LoadedMap>,
}

impl Default for BuiltinBotBrain {
    fn default() -> Self {
        Self::new()
    }
}

fn yaw_pole_map(c: &MapCollision) -> YawPoleMap<'_> {
    YawPoleMap { bounds: c.map.bounds, team_a: Some(c.map.team_a), team_b: Some(c.map.team_b), wall_corners: &c.map.wall_corners }
}

fn wire_action(action: Option<Ready>) -> Option<ReadyAction> {
    let action = action?;
    let input = action.input.map(|s| BotInputIntent {
        forward: s.forward,
        backward: s.backward,
        left: s.left,
        right: s.right,
        jump: s.jump,
        sprint: s.sprint,
        crouch: s.crouch,
        yaw: s.yaw,
        pitch: s.pitch,
    });
    let look_samples = match (&input, &action.look_samples) {
        (Some(_), Some(samples)) if !samples.is_empty() => {
            samples.iter().map(|s| BotLookSample { yaw: s.yaw, pitch: s.pitch }).collect()
        }
        _ => Vec::new(),
    };
    Some(ReadyAction {
        melee: action.melee == Some(true) && input.is_some(),
        input,
        look_samples,
        shoot: if action.shoot == Some(true) { Some(true) } else { None },
        reload: if action.reload == Some(true) { Some(true) } else { None },
        weapon: action.weapon.filter(|w| w.is_finite()).map(|w| w as u16),
        ability: action.ability.filter(|a| !a.is_empty()).map(str::to_owned),
    })
}

impl BuiltinBotBrain {
    pub fn new() -> Self {
        Self::with_hooks(Box::new(PublicHooks))
    }

    pub fn with_hooks(hooks: Box<dyn BrainHooks>) -> Self {
        Self { hooks, slots: Vec::new(), map: None }
    }

    fn create_slot(&self, d: &BotDefinition, explicit: Option<&Arc<BotBrainConfig>>) -> Slot {
        let initial_random_state = normalize_seed(d.random_seed);
        // batch.ts `configFor`: an in-process config wins over the profile.
        let config = match explicit {
            Some(c) => (**c).clone(),
            None => self.hooks.resolve_config(&d.profile),
        };
        Slot {
            id: d.id.clone(),
            profile: d.profile.clone(),
            config: explicit.cloned(),
            initial_random_state,
            rng: BotRng::from_state(initial_random_state),
            state: BotBrainState::default(),
            brain: if config.zombie {
                SlotBrain::Zombie(ZombieBrain::new(&config))
            } else {
                SlotBrain::Pipeline(Box::new(PipelineBrain::new(&config)))
            },
        }
    }

    fn teammate_camps(&self, players: &[Player]) -> Vec<TeammateCampClaim> {
        let mut out = Vec::new();
        for slot in &self.slots {
            let Some(p) = players.iter().find(|p| p.id == slot.id) else { continue };
            if !p.alive || !slot.state.door_camp_active {
                continue;
            }
            let (x, z) = (slot.state.door_camp_plant_x, slot.state.door_camp_plant_z);
            if !x.is_finite() || !z.is_finite() {
                continue;
            }
            out.push(TeammateCampClaim { x, z });
        }
        out
    }
}

impl BotBrain for BuiltinBotBrain {
    fn engine_version(&self) -> &str {
        "doors-bot-builtin-0.2.0"
    }

    fn load_map(&mut self, revision: &str, collision: Arc<MapCollision>) {
        if self.map.as_ref().is_some_and(|m| m.revision == revision) {
            return;
        }
        // batch.ts builds its own copy: fresh (doors shut, windows sealed) and,
        // since only zombies move on a zombots map, with the zombie window body.
        let mut collision = if collision.map.is_zombots() {
            MapCollision::new(collision.map.clone(), WindowBody::Zombie)
        } else {
            (*collision).clone()
        };
        collision.use_bot_engine_math();
        // runtimeMap: maps saved without corners get them once here.
        if collision.map.wall_corners.is_empty() {
            collision.map.wall_corners = recompute_wall_corners(&collision.map, None);
        }
        let zombie_windows = ZombieWindowNav::build(&mut collision);
        let (poles_a, poles_b) = team_poles(&collision);
        self.map = Some(LoadedMap {
            revision: revision.to_owned(),
            collision,
            poles_a,
            poles_b,
            nav_open_key: None,
            zombie_windows,
        });
    }

    fn synchronize_bots(&mut self, bots: &[BotDefinition]) {
        self.synchronize_bots_with_configs(bots, &[]);
    }

    fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput> {
        self.think_batch_with_heat(input, None)
    }
}

impl BuiltinBotBrain {
    /// `synchronizeBots` with in-process configs (TS `BotDefinition.config`,
    /// which never crosses the wire): `configs[i]` belongs to `bots[i]`, and a
    /// missing entry means none. A slot is kept only when id, seed, profile and
    /// config identity (`Arc::ptr_eq`, TS `===`) all match.
    pub fn synchronize_bots_with_configs(&mut self, bots: &[BotDefinition], configs: &[Option<Arc<BotBrainConfig>>]) {
        let mut old = std::mem::take(&mut self.slots);
        let mut next: Vec<Slot> = Vec::new();
        for (i, d) in bots.iter().enumerate() {
            if next.iter().any(|s| s.id == d.id) {
                continue;
            }
            let explicit = configs.get(i).and_then(Option::as_ref);
            let seed = normalize_seed(d.random_seed);
            let same_config = |s: &Slot| match (&s.config, explicit) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            match old
                .iter()
                .position(|s| s.id == d.id && s.initial_random_state == seed && s.profile == d.profile && same_config(s))
            {
                Some(at) => next.push(old.swap_remove(at)),
                None => next.push(self.create_slot(d, explicit)),
            }
        }
        self.slots = next;
    }

    /// `thinkBatch` with a frame-level `humanHeatByPole` table. The host never
    /// sends one; the official pool brain injects its compiled priors here.
    pub fn think_batch_with_heat(&mut self, input: &ThinkBatchInput, heat: Option<&OrderedF64Map>) -> Option<ThinkBatchOutput> {
        let frame = &input.frame;
        let players: Vec<Player> = frame.players.iter().map(Player::from_snapshot).collect();
        let camps = self.teammate_camps(&players);
        let valid_map = self.map.as_ref().is_some_and(|m| m.revision == frame.map_revision);
        if let Some(m) = self.map.as_mut() {
            m.collision.door_walk_in_enabled = frame.doors_open;
            if valid_map && let Some(ids) = &frame.open_sliding_door_ids {
                for id in ids {
                    if !m.collision.is_sliding_door_open(id) {
                        m.collision.open_sliding_door(id);
                    }
                }
                if let Some(nav) = m.zombie_windows.as_mut() {
                    nav.open_doors(ids, &mut m.collision);
                }
                let open_ids = unique_door_ids(ids);
                let key = sliding_door_set_key(&open_ids);
                if m.nav_open_key.as_deref() != Some(key.as_str()) {
                    m.nav_open_key = Some(key);
                    m.collision.map.wall_corners = recompute_wall_corners(&m.collision.map, Some(&open_ids));
                    (m.poles_a, m.poles_b) = team_poles(&m.collision);
                }
            }
        }
        let hooks = self.hooks.as_ref();
        // Split borrows: the view reads the collision while a zombie's plan
        // updates the window nav's chase cache.
        let mut map = self.map.as_mut().map(|m| (&m.collision, &m.poles_a, &m.poles_b, m.zombie_windows.as_mut()));
        let mut decisions = Vec::with_capacity(input.bots.len());
        for requested in &input.bots {
            let mut action = None;
            let slot = self.slots.iter_mut().find(|s| s.id == requested.bot_id);
            let me = players.iter().find(|p| p.id == requested.bot_id);
            if let (true, Some((collision, poles_a, poles_b, nav)), Some(slot), Some(me)) =
                (valid_map, map.as_mut(), slot, me)
                && me.spawned_at_tick == requested.spawned_at_tick
            {
                let (combat_delay_ms, door_push) = match me.team {
                    BotTeam::A => (frame.combat_delay_ms_a, frame.door_push_a),
                    BotTeam::B => (frame.combat_delay_ms_b, frame.door_push_b),
                };
                let objective_directive =
                    frame.players.iter().find(|s| s.id == me.id).and_then(|s| s.objective_directive);
                let poles = match pole_team(me.team) {
                    YawPoleTeam::A => *poles_a,
                    YawPoleTeam::B => *poles_b,
                };
                let view = WorldView {
                    tick: f64::from(frame.tick),
                    sim_delta: frame.sim_delta,
                    me,
                    players: &players,
                    collision,
                    map: &collision.map,
                    pole_map: yaw_pole_map(collision),
                    wall_poles: &poles.0,
                    enemy_door_poles: &poles.1,
                    doors_open: frame.doors_open,
                    door_change_tick: frame.door_change_tick.map_or(f64::NAN, f64::from),
                    teammate_camps: &camps,
                    team_score_a: frame.team_score_a,
                    team_score_b: frame.team_score_b,
                    human_heat_by_pole: heat,
                    match_over: frame.match_over,
                    zombie_lure: frame.zombie_lure,
                    combat_delay_ms,
                    objective_directive,
                    door_push,
                };
                action = wire_action(match &slot.brain {
                    SlotBrain::Pipeline(brain) => brain.think(&view, &mut slot.state, hooks, &mut slot.rng),
                    SlotBrain::Zombie(brain) => {
                        let windows = nav.as_deref_mut().map(|n| n as &mut dyn ZombieWindowPlanner);
                        brain.think(&view, &mut slot.state, hooks, &mut slot.rng, windows)
                    }
                });
            }
            decisions.push(BotDecision { bot_id: requested.bot_id.clone(), spawned_at_tick: requested.spawned_at_tick, action });
        }
        Some(ThinkBatchOutput {
            tick: frame.tick,
            apply_tick: input.apply_tick,
            map_revision: frame.map_revision.clone(),
            decisions,
        })
    }
}
