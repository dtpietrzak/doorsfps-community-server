//! Live zombots slot. Rules stay in `doors-sim`; this file turns their intents
//! into bots, door opens, arming, and HUD packets.
//!
//! The room calls [`ZombotsRuntime::step`] once per tick, after weapons and
//! before movement, so a buy or a revive lands before `MovePhysics`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use doors_bot_protocol::default_map_revision;

use doors_math::{SimRng, exact_cos, exact_sin, round};
use doors_net::{
    ZombotsDoorPaid, ZombotsFeedEvent, ZombotsHudPayload, ZombotsHudPlayer, ZombotsHudRevive,
    ZombotsPhase as WirePhase, ZombotsPointReason as WireReason, ZombotsRackWeapon as WireWeapon,
};
use doors_sim::zombots::{
    Armory, DistractorTracker, ReviveTracker, Xz, ZOMBOTS_SIM_RULES, ZOMBOTS_TUNING, ZombotsDoorState,
    ZombotsEvent, ZombotsGunRack, ZombotsIntent, ZombotsInteractRack, ZombotsInteractTarget,
    ZombotsLayout, ZombotsMatch, ZombotsPhase, ZombotsPointsReason, ZombotsRackWeapon,
    ZombotsSpawnPoint, ZombieWatch, ZombieWatchBody, ZombieWatchDecision, ZombieWatchStats,
    ZompointsLedger, distractor_duration_ticks, distractor_lure_point, resolve_zombots_interact,
    try_buy_from_rack, try_power_recharge, zombie_arrival_yaw, zombot_zombie_id, zombot_zombie_name,
    zombots_layout, zombots_spawn_gate, zombots_unlocked_phases,
};
use doors_sim::{EntityRole, HitZone, PlayerEquipment, PlayerManager, ShootOutcome, TICK_HZ, Team};
use doors_world::{DoorsMap, GunRackKind, MapCollision, Vec2, WindowBody};

/// Humans play on A. Zombies are B, the side shots and swings care about.
pub const ZOMBOTS_HUMAN_TEAM: Team = Team::A;
pub const ZOMBOTS_ZOMBIE_TEAM: Team = Team::B;

/// TS `zombieEquipment` (`bots/BotManager.ts`): the "Zombie" part on every
/// slot that has one, the rest default. Indices are `indexOf("Zombie")` in
/// `HEAD_` / `SHOULDER_` / `BODY_` / `LEG_PART_LABELS` (`shared/sim/game.ts`).
pub fn zombie_equipment() -> PlayerEquipment {
    PlayerEquipment {
        head: 19,
        shoulder: 7,
        body: 14,
        leg: 8,
        ..PlayerEquipment::default()
    }
}

/// A connected human who has not sent MapLoaded by then goes back to the menu.
pub const ZOMBOTS_LOAD_TIMEOUT_MS: f64 = 60_000.0;

const TICK_MS: f64 = 1000.0 / TICK_HZ as f64;

const LOAD_TIMEOUT_MESSAGE: &str = "Zombots: your game didn't finish loading in time.";
const RETURN_MESSAGE: &str = "Returning to main menu.";

/// One human sent back to the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombotsDismiss {
    pub player_id: String,
    pub reason: &'static str,
    pub message: &'static str,
}

/// What one zombots step asks the room to broadcast or apply.
#[derive(Debug, Clone, Default)]
pub struct ZombotsEffects {
    pub joined_bots: Vec<String>,
    pub left_bots: Vec<String>,
    /// HUD block for this tick, feed included. `None` when nothing changed.
    pub hud: Option<ZombotsHudPayload>,
    /// The run ended this tick. The match is already over inside the sim.
    pub end: bool,
    /// `reset_idle` already swapped the collision. The room reloads the bot worker.
    pub collision_reset: bool,
    pub dismiss: Vec<ZombotsDismiss>,
    /// Room drops `dismiss`, then calls [`ZombotsRuntime::reset_idle`].
    pub then_reset: bool,
    /// First loaded human of this run. The room rotates the match id.
    pub begin_identity: bool,
}

struct PlannedRack {
    id: String,
    center: Xz,
    facing: Option<Xz>,
    kind: GunRackKind,
}

struct MapPlan {
    map_name: String,
    layout: ZombotsLayout,
    racks: Vec<PlannedRack>,
}

struct WaveClock {
    last: ZombotsPhase,
    next: u32,
}

impl WaveClock {
    fn new() -> Self {
        Self {
            last: ZombotsPhase::Waiting,
            next: 0,
        }
    }

    fn track(&mut self, phase: ZombotsPhase, ms_until: f64, tick: u32) {
        if phase == ZombotsPhase::Intermission && self.last != ZombotsPhase::Intermission {
            let steps = round(ms_until / TICK_MS);
            let add = if steps.is_finite() && steps > 0.0 {
                steps as u32
            } else {
                0
            };
            self.next = tick.saturating_add(add);
        }
        if phase != ZombotsPhase::Intermission {
            self.next = 0;
        }
        self.last = phase;
    }
}

struct Run {
    zm: ZombotsMatch,
    agent_rng: Rc<RefCell<SimRng>>,
    ledger: ZompointsLedger,
    revive: ReviveTracker,
    armory: Armory,
    doors: ZombotsDoorState,
    distractor: DistractorTracker,
    headshots: Vec<(String, u32)>,
}

pub struct ZombotsRuntime {
    on: bool,
    plan: Option<MapPlan>,
    run: Option<Run>,
    pending_events: Vec<ZombotsEvent>,
    /// One interact per player per tick. The first one counts.
    pending_interacts: Vec<(String, f64, f64)>,
    zombies: Vec<String>,
    watch: ZombieWatch,
    zombie_seq: u32,
    loaded: Vec<String>,
    first_seen: Vec<(String, f64)>,
    wave_clock: WaveClock,
    feed: Vec<ZombotsFeedEvent>,
    last_quiet: Option<ZombotsHudPayload>,
    hud_tick: u32,
    identity_begun: bool,
    /// Collisions built so far. Each run's gets its own `:runN` revision.
    collision_serial: u32,
}

impl ZombotsRuntime {
    pub fn new(on: bool) -> Self {
        Self {
            on,
            plan: None,
            run: None,
            pending_events: Vec::new(),
            pending_interacts: Vec::new(),
            zombies: Vec::new(),
            watch: ZombieWatch::new(),
            zombie_seq: 0,
            loaded: Vec::new(),
            first_seen: Vec::new(),
            wave_clock: WaveClock::new(),
            feed: Vec::new(),
            last_quiet: None,
            hud_tick: 0,
            identity_begun: false,
            collision_serial: 0,
        }
    }

    pub const fn enabled(&self) -> bool {
        self.on
    }

    /// `default_map_revision` plus `:runN`, as TS `stableMapRevision` does for
    /// a zombots collision. Doors only open inside one collision, so each
    /// run's revision differs and a brain that skips reloading an unchanged
    /// revision rebuilds with every door shut.
    pub fn map_revision(&self, pm: &PlayerManager) -> String {
        format!(
            "{}:run{}",
            default_map_revision(&pm.collision.map),
            self.collision_serial
        )
    }

    /// Sim rules on, a run waiting for the first loaded human.
    pub fn activate(&mut self, pm: &mut PlayerManager) {
        if !self.on {
            return;
        }
        self.fresh_run(pm);
    }

    pub fn mark_loaded(&mut self, player_id: &str) {
        if !self.on {
            return;
        }
        if !self.loaded.iter().any(|id| id == player_id) {
            self.loaded.push(player_id.to_owned());
        }
        self.first_seen.retain(|(id, _)| id != player_id);
    }

    pub fn is_loaded(&self, player_id: &str) -> bool {
        self.loaded.iter().any(|id| id == player_id)
    }

    pub fn queue_interact(&mut self, player_id: &str, yaw: f64, pitch: f64) {
        if !self.on || self.run.is_none() {
            return;
        }
        if self.pending_interacts.iter().any(|(id, _, _)| id == player_id) {
            return;
        }
        self.pending_interacts.push((player_id.to_owned(), yaw, pitch));
    }

    /// Quiet HUD for Welcome and GameOver. No feed events.
    pub fn welcome_hud(&self) -> Option<ZombotsHudPayload> {
        let run = self.run.as_ref()?;
        Some(self.build_hud(run, &[]))
    }

    pub fn lure(&self) -> Option<Vec2> {
        let run = self.run.as_ref()?;
        let active = run.distractor.active_at(self.hud_tick)?;
        Some(Vec2::new(active.point.x, active.point.z))
    }

    pub fn wave_reached(&self) -> Option<u32> {
        self.run.as_ref().map(|run| run.zm.wave())
    }

    /// One tick of rules, right after weapons. `outcomes` are this tick's shots.
    pub fn step(
        &mut self,
        pm: &mut PlayerManager,
        tick: u32,
        outcomes: &[ShootOutcome],
    ) -> ZombotsEffects {
        let mut fx = ZombotsEffects::default();
        if !self.on {
            return fx;
        }
        let Some(mut run) = self.run.take() else {
            return fx;
        };
        self.hud_tick = tick;
        if pm.match_over {
            self.pending_interacts.clear();
            self.run = Some(run);
            // Last party left during the end-of-run sit: idle now (TS
            // `dropPlayer` -> `resetIdle`), so the next party does not join an
            // ended run and get sent to the menu when the sit ends.
            if pm.human_count() == 0 {
                fx.then_reset = true;
            }
            return fx;
        }

        let mut events = std::mem::take(&mut self.pending_events);
        self.sync_roster(pm, &mut run, &mut events, &mut fx);
        if !run.zm.humans().is_empty() && pm.human_count() == 0 {
            drop(run);
            fx.left_bots.append(&mut self.reset_idle(pm, tick));
            fx.collision_reset = true;
            return fx;
        }
        if run.distractor.expire(tick) {
            fx.hud = Some(ZombotsHudPayload::default_placeholder());
        }
        // The placeholder above is replaced once the HUD is built. Expire only
        // marks the block dirty; a real packet is assembled at the end.
        let mut dirty = run.distractor.active_at(tick).is_none() && fx.hud.is_some();
        fx.hud = None;

        self.collect_combat(pm, &mut run, outcomes, &mut events, tick, &mut fx);
        self.collect_downs(pm, &mut run, &mut events);
        dirty |= self.observe_looks(pm, &mut run, tick);
        dirty |= self.resolve_interacts(pm, &mut run, tick, &mut fx);

        let plan = self.plan.as_ref();
        let allowed = plan
            .map(|plan| {
                let unlocked = zombots_unlocked_phases(&plan.layout, &run.doors.open_ids());
                zombots_spawn_gate(&plan.layout, unlocked)
            })
            .unwrap_or_default();
        self.watch_stuck(pm, &mut run, &allowed, tick, &mut events, &mut fx);

        *run.agent_rng.borrow_mut() = pm.rng.agents;
        let intents = run.zm.tick(TICK_MS, &events, &|id| allowed.iter().any(|s| s == id));
        pm.rng.agents = *run.agent_rng.borrow();

        for intent in intents {
            if self.apply_intent(pm, &mut run, &intent, tick, &mut fx) {
                fx.end = true;
            }
        }
        self.wave_clock.track(run.zm.phase(), run.zm.ms_until_next_wave(), tick);
        if !self.feed.is_empty() {
            dirty = true;
        }
        let quiet = self.build_hud(&run, &[]);
        if dirty || self.last_quiet.as_ref() != Some(&quiet) {
            self.last_quiet = Some(quiet);
            let packet = self.build_hud(&run, &self.feed);
            self.feed.clear();
            fx.hud = Some(packet);
        }
        self.run = Some(run);
        fx
    }

    /// Load gate. Downed, dead, and match-over humans are not this list.
    pub fn load_timeouts(&mut self, pm: &PlayerManager, now_ms: f64) -> Vec<ZombotsDismiss> {
        if !self.on {
            return Vec::new();
        }
        let mut late = Vec::new();
        for player in pm.players.iter().filter(|p| p.role == EntityRole::Human) {
            if self.is_loaded(&player.id) {
                continue;
            }
            if let Some((_, seen)) = self.first_seen.iter().find(|(id, _)| id == &player.id) {
                if now_ms - *seen >= ZOMBOTS_LOAD_TIMEOUT_MS && !player.connection_issue {
                    late.push(player.id.clone());
                }
            } else {
                self.first_seen.push((player.id.clone(), now_ms));
            }
        }
        for id in &late {
            self.first_seen.retain(|(key, _)| key != id);
        }
        late.into_iter()
            .map(|player_id| ZombotsDismiss {
                player_id,
                reason: "return_to_menu",
                message: LOAD_TIMEOUT_MESSAGE,
            })
            .collect()
    }

    /// Intermission ended. The room dismisses these humans, then [`Self::reset_idle`].
    pub fn close_if_due(&self, pm: &PlayerManager, tick: u32) -> ZombotsEffects {
        let mut fx = ZombotsEffects::default();
        if !self.on || !pm.is_restart_due(tick) {
            return fx;
        }
        for player in pm.players.iter().filter(|p| p.role == EntityRole::Human) {
            fx.dismiss.push(ZombotsDismiss {
                player_id: player.id.clone(),
                reason: "return_to_menu",
                message: RETURN_MESSAGE,
            });
        }
        fx.then_reset = true;
        fx
    }

    /// Last party left, or the sit ended. Doors shut because the collision is new.
    pub fn reset_idle(&mut self, pm: &mut PlayerManager, tick: u32) -> Vec<String> {
        if !self.on {
            return Vec::new();
        }
        self.loaded.clear();
        self.first_seen.clear();
        let left = self.fresh_run(pm);
        pm.clear_scheduled_restart();
        pm.start_new_match(tick);
        left
    }

    fn fresh_run(&mut self, pm: &mut PlayerManager) -> Vec<String> {
        let left = self.zombies.clone();
        for id in &left {
            pm.remove_player(id);
        }
        self.zombies.clear();
        self.watch.clear();
        self.zombie_seq = 0;
        self.pending_events.clear();
        self.pending_interacts.clear();
        self.feed.clear();
        self.wave_clock = WaveClock::new();
        self.last_quiet = None;
        self.identity_begun = false;

        let map = pad_map(pm.collision.map.clone());
        if self.plan.as_ref().is_none_or(|plan| plan.map_name != map.name) {
            self.plan = Some(build_plan(&map));
        }
        let collision = Arc::new(MapCollision::new(map.clone(), WindowBody::Human));
        pm.swap_collision(collision);
        self.collision_serial += 1;
        pm.set_zombots_rules(Some(ZOMBOTS_SIM_RULES));

        let spawns = map
            .zombie_spawns
            .iter()
            .map(|spawn| ZombotsSpawnPoint {
                id: spawn.id.clone(),
                p: Xz { x: spawn.p.x, z: spawn.p.z },
            })
            .collect();
        let agent_rng = Rc::new(RefCell::new(pm.rng.agents));
        let rng_draw = Rc::clone(&agent_rng);
        let zm = ZombotsMatch::new(
            spawns,
            Box::new(move || rng_draw.borrow_mut().next_f64()),
            None,
        );
        self.run = Some(Run {
            zm,
            agent_rng,
            ledger: ZompointsLedger::new(),
            revive: ReviveTracker::new(),
            armory: Armory::new(),
            doors: ZombotsDoorState::from_map(&map),
            distractor: DistractorTracker::new(),
            headshots: Vec::new(),
        });
        left
    }

    fn sync_roster(
        &mut self,
        pm: &PlayerManager,
        run: &mut Run,
        events: &mut Vec<ZombotsEvent>,
        fx: &mut ZombotsEffects,
    ) {
        let mut present = Vec::new();
        for player in pm.players.iter().filter(|p| p.role == EntityRole::Human) {
            present.push(player.id.clone());
            if !self.is_loaded(&player.id) || run.zm.humans().iter().any(|id| id == &player.id) {
                continue;
            }
            if player.downed {
                continue;
            }
            if !self.identity_begun {
                self.identity_begun = true;
                fx.begin_identity = true;
            }
            events.push(ZombotsEvent::PlayerJoined {
                player_id: player.id.clone(),
            });
            if let Some(seeded) = run.ledger.join(&player.id) {
                push_intent(&mut self.feed, &seeded);
            }
            run.armory.join(&player.id);
        }
        let gone: Vec<String> = run
            .zm
            .humans()
            .iter()
            .filter(|id| !present.iter().any(|have| have == *id))
            .cloned()
            .collect();
        for id in gone {
            events.push(ZombotsEvent::PlayerLeft { player_id: id.clone() });
            run.ledger.leave(&id);
            run.armory.leave(&id);
            run.revive.leave(&id);
            run.headshots.retain(|(key, _)| key != &id);
            self.loaded.retain(|key| key != &id);
        }
        self.loaded.retain(|id| present.iter().any(|have| have == id));
    }

    fn collect_combat(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        outcomes: &[ShootOutcome],
        events: &mut Vec<ZombotsEvent>,
        tick: u32,
        fx: &mut ZombotsEffects,
    ) {
        for outcome in outcomes {
            for damage in &outcome.damages {
                if damage.damage > 0 && self.zombies.iter().any(|id| id == &damage.attacker_id) {
                    self.mark_progress(pm, &damage.attacker_id, tick);
                }
                if !self.zombies.iter().any(|id| id == &damage.victim_id) {
                    continue;
                }
                let by = run
                    .zm
                    .humans()
                    .iter()
                    .any(|id| id == &damage.attacker_id)
                    .then(|| damage.attacker_id.clone());
                if let Some(by) = by.as_ref()
                    && damage.damage > 0
                {
                    self.mark_progress(pm, &damage.victim_id, tick);
                    events.push(ZombotsEvent::ZombieHit {
                        by: by.clone(),
                        zombie_id: damage.victim_id.clone(),
                    });
                    let intent = run.ledger.award_hit(by, damage.zone == HitZone::Head);
                    push_intent(&mut self.feed, &intent);
                    if damage.zone == HitZone::Head {
                        note_headshot(&mut run.headshots, by);
                    }
                }
                let killed = damage.remaining_health <= 0.0
                    || outcome.deaths.iter().any(|death| death.victim_id == damage.victim_id);
                if killed {
                    events.push(ZombotsEvent::ZombieKilled {
                        by: by.clone(),
                        zombie_id: damage.victim_id.clone(),
                    });
                    if let Some(by) = by.as_ref() {
                        let intent = run.ledger.award_kill(by);
                        push_intent(&mut self.feed, &intent);
                    }
                    self.remove_zombie(pm, &damage.victim_id, &mut fx.left_bots);
                }
            }
        }
        let ids = self.zombies.clone();
        for id in ids {
            let alive = pm.get_player(&id).is_some_and(|player| player.alive);
            if alive {
                continue;
            }
            events.push(ZombotsEvent::ZombieKilled {
                by: None,
                zombie_id: id.clone(),
            });
            self.remove_zombie(pm, &id, &mut fx.left_bots);
        }
    }

    fn mark_progress(&mut self, pm: &PlayerManager, id: &str, tick: u32) {
        let Some(player) = pm.get_player(id) else {
            return;
        };
        self.watch.mark_progress(id, tick, player.health);
    }

    fn remove_zombie(&mut self, pm: &mut PlayerManager, id: &str, left: &mut Vec<String>) {
        self.watch.forget(id);
        let Some(index) = self.zombies.iter().position(|zombie| zombie == id) else {
            return;
        };
        self.zombies.remove(index);
        pm.remove_player(id);
        left.push(id.to_owned());
    }

    fn watch_stuck(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        allowed: &[String],
        tick: u32,
        events: &mut Vec<ZombotsEvent>,
        fx: &mut ZombotsEffects,
    ) {
        if self.zombies.is_empty() {
            return;
        }
        let mut bodies = Vec::new();
        for id in &self.zombies {
            let Some(player) = pm.get_player(id) else {
                continue;
            };
            if !player.alive {
                continue;
            }
            bodies.push(ZombieWatchBody {
                id: id.clone(),
                x: player.move_state.x,
                z: player.move_state.z,
                health: player.health,
            });
        }
        let humans: Vec<Xz> = pm
            .players
            .iter()
            .filter(|player| player.role == EntityRole::Human && player.alive)
            .map(|player| Xz {
                x: player.move_state.x,
                z: player.move_state.z,
            })
            .collect();
        let spawns: Vec<ZombotsSpawnPoint> = pm
            .collision
            .map
            .zombie_spawns
            .iter()
            .map(|spawn| ZombotsSpawnPoint {
                id: spawn.id.clone(),
                p: Xz { x: spawn.p.x, z: spawn.p.z },
            })
            .collect();
        let lure = run.distractor.active_at(tick).map(|active| active.point);
        let decisions = self.watch.step(
            tick,
            TICK_MS,
            &bodies,
            &humans,
            lure,
            &spawns,
            &|id| allowed.iter().any(|spawn| spawn == id),
            self.zombie_seq,
        );
        let map_name = pm.collision.map.name.clone();
        let bounds = pm.collision.map.bounds;
        let wave = run.zm.wave();
        for decision in decisions {
            match decision {
                ZombieWatchDecision::Kill { id, reason, stats } => {
                    let pos = pm
                        .get_player(&id)
                        .map(|player| Xz {
                            x: player.move_state.x,
                            z: player.move_state.z,
                        })
                        .unwrap_or(Xz { x: f64::NAN, z: f64::NAN });
                    log_stuck(&map_name, wave, &format!("kill:{reason}"), &id, pos, &stats, None);
                    events.push(ZombotsEvent::ZombieKilled {
                        by: None,
                        zombie_id: id.clone(),
                    });
                    self.remove_zombie(pm, &id, &mut fx.left_bots);
                }
                ZombieWatchDecision::Relocate { id, from, spawn, stats } => {
                    let yaw = zombie_arrival_yaw(
                        bounds.min_x,
                        bounds.max_x,
                        bounds.min_z,
                        bounds.max_z,
                        spawn.p.x,
                        spawn.p.z,
                    );
                    if let Some(player) = pm.get_player_mut(&id) {
                        player.place_at(spawn.p.x, spawn.p.z, yaw, tick);
                    }
                    log_stuck(
                        &map_name,
                        wave,
                        "relocate",
                        &id,
                        from,
                        &stats,
                        Some(&spawn.id),
                    );
                }
            }
        }
    }

    fn collect_downs(&mut self, pm: &PlayerManager, run: &mut Run, events: &mut Vec<ZombotsEvent>) {
        let humans = run.zm.humans().to_vec();
        for id in humans {
            if run.zm.is_downed(&id) {
                continue;
            }
            if !pm.get_player(&id).is_some_and(|player| player.downed) {
                continue;
            }
            events.push(ZombotsEvent::PlayerDowned { player_id: id.clone() });
            run.revive.leave(&id);
            self.feed.push(ZombotsFeedEvent::PlayerDowned { player_id: id });
        }
    }

    fn observe_looks(&mut self, pm: &PlayerManager, run: &mut Run, tick: u32) -> bool {
        let any_downed = run.zm.humans().iter().any(|id| run.zm.is_downed(id));
        let humans = run.zm.humans().to_vec();
        let mut dirty = false;
        for id in humans {
            if run.zm.is_downed(&id) {
                continue;
            }
            let before = run.revive.progress(&id).map(|(_, presses)| presses).unwrap_or(0);
            let target = if any_downed {
                pm.downed_body_in_sight(&id, ZOMBOTS_TUNING.revive.reach, tick)
            } else {
                None
            };
            run.revive.observe_look(&id, target.as_deref());
            let after = run.revive.progress(&id).map(|(_, presses)| presses).unwrap_or(0);
            if before > 0 && after == 0 {
                dirty = true;
            }
        }
        dirty
    }

    fn resolve_interacts(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        tick: u32,
        fx: &mut ZombotsEffects,
    ) -> bool {
        if self.pending_interacts.is_empty() {
            return false;
        }
        let mut queued = std::mem::take(&mut self.pending_interacts);
        queued.sort_by(|a, b| a.0.cmp(&b.0));
        let mut dirty = false;
        let racks = self
            .plan
            .as_ref()
            .map(interact_racks)
            .unwrap_or_default();
        for (id, yaw, _pitch) in queued {
            let Some(player) = pm.get_player(&id) else {
                continue;
            };
            if !player.alive || player.downed || !run.zm.humans().iter().any(|human| human == &id) {
                continue;
            }
            let look_yaw = if yaw.is_finite() { yaw } else { player.yaw };
            let eye = Xz {
                x: player.move_state.x,
                z: player.move_state.z,
            };
            let any_downed = run.zm.humans().iter().any(|human| run.zm.is_downed(human));
            let downed = if any_downed {
                pm.downed_body_in_sight(&id, ZOMBOTS_TUNING.revive.reach, tick)
            } else {
                None
            };
            let look = Xz {
                x: -exact_sin(look_yaw),
                z: -exact_cos(look_yaw),
            };
            let target = resolve_zombots_interact(
                eye,
                look,
                downed.as_deref(),
                run.doors.all(),
                &|door_id| run.doors.is_open(door_id),
                &racks,
            );
            let Some(target) = target else {
                continue;
            };
            match target {
                ZombotsInteractTarget::Revive { .. } => {
                    dirty |= self.press_revive(pm, run, &id, downed.as_deref(), tick);
                }
                ZombotsInteractTarget::Door { door_id } => {
                    dirty |= self.buy_door(pm, run, &id, &door_id, eye);
                }
                ZombotsInteractTarget::Rack { rack_id } => {
                    dirty |= self.take_rack(pm, run, &id, &rack_id, eye, tick, fx);
                }
            }
        }
        dirty
    }

    fn press_revive(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        reviver_id: &str,
        in_sight: Option<&str>,
        tick: u32,
    ) -> bool {
        run.revive.observe_look(reviver_id, in_sight);
        let in_reach = run
            .revive
            .progress(reviver_id)
            .is_some_and(|(target, _)| Some(target) == in_sight);
        let feed = &mut self.feed;
        let result = {
            let ledger = &mut run.ledger;
            let humans = &run.zm;
            run.revive.press(
                reviver_id,
                &|id| humans.is_downed(id),
                &|id| humans.humans().iter().any(|human| human == id),
                &mut |cost| {
                    let spent = ledger.try_spend(reviver_id, cost, ZombotsPointsReason::RevivePress);
                    if spent.ok
                        && let Some(intent) = spent.intent
                    {
                        push_intent(feed, &intent);
                    }
                    spent.ok
                },
                in_reach,
            )
        };
        let (target_id, health, intent) = match result {
            doors_sim::zombots::ReviveResult::Refused { .. } => return false,
            doors_sim::zombots::ReviveResult::Progress { .. } => return true,
            doors_sim::zombots::ReviveResult::Revived { target_id, health, intent } => {
                (target_id, health, intent)
            }
        };
        let revived = pm
            .get_player_mut(&target_id)
            .is_some_and(|player| player.revive_in_place(health, tick));
        if !revived {
            return true;
        }
        run.zm.mark_revived(&target_id);
        push_intent(&mut self.feed, &intent);
        true
    }

    fn buy_door(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        player_id: &str,
        door_id: &str,
        eye: Xz,
    ) -> bool {
        let feed = &mut self.feed;
        let bought = {
            let ledger = &mut run.ledger;
            run.doors.try_open_door(player_id, door_id, eye, &mut |cost| {
                let spent = ledger.try_spend(player_id, cost, ZombotsPointsReason::Door);
                if !spent.ok {
                    return None;
                }
                if let Some(intent) = spent.intent {
                    push_intent(feed, &intent);
                }
                Some(spent.points)
            })
        };
        let Ok(bought) = bought else {
            return false;
        };
        let Some(intent) = bought.intent else {
            return true;
        };
        push_intent(&mut self.feed, &intent);
        pm.open_zombots_door(door_id);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn take_rack(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        player_id: &str,
        rack_id: &str,
        eye: Xz,
        tick: u32,
        _fx: &mut ZombotsEffects,
    ) -> bool {
        let Some(plan) = self.plan.as_ref() else {
            return false;
        };
        let Some(rack) = plan.racks.iter().find(|rack| rack.id == rack_id) else {
            return false;
        };
        let kind = rack.kind;
        let center = rack.center;
        let facing = rack.facing;
        let id = rack.id.clone();
        match kind {
            GunRackKind::Pistol | GunRackKind::Rifle | GunRackKind::Shotgun => {
                let Some(weapon) = rack_weapon(kind) else {
                    return false;
                };
                self.buy_gun(pm, run, player_id, &id, weapon, center, eye, tick)
            }
            GunRackKind::Distractor => {
                self.use_distractor(run, player_id, &id, center, facing, eye, tick)
            }
            GunRackKind::Power => self.use_power(pm, run, player_id, center, eye, tick),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn buy_gun(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        player_id: &str,
        rack_id: &str,
        weapon: ZombotsRackWeapon,
        center: Xz,
        eye: Xz,
        tick: u32,
    ) -> bool {
        let weapon_id = doors_sim::zombots::rack_weapon_id(weapon);
        let spare_clips = pm
            .get_player(player_id)
            .map(|player| player.spare_clips_of(weapon_id) as i32)
            .unwrap_or(0);
        let spare_full = pm
            .get_player(player_id)
            .is_some_and(|player| player.has_full_spare_clips(weapon_id));
        let downed = run.zm.is_downed(player_id);
        let rack = ZombotsGunRack {
            id: rack_id.to_owned(),
            weapon,
            center,
        };
        let feed = &mut self.feed;
        let bought = {
            let ledger = &mut run.ledger;
            try_buy_from_rack(
                &mut run.armory,
                player_id,
                &rack,
                eye,
                downed,
                spare_clips,
                spare_full,
                &mut |cost| {
                    let spent = ledger.try_spend(player_id, cost, ZombotsPointsReason::GunRack);
                    if spent.ok
                        && let Some(intent) = spent.intent
                    {
                        push_intent(feed, &intent);
                    }
                    spent.ok
                },
            )
        };
        match bought {
            Err(doors_sim::zombots::RackBuyRefusal::Full) => {
                self.feed.push(ZombotsFeedEvent::RackRefused {
                    player_id: player_id.to_owned(),
                    rack_id: rack_id.to_owned(),
                });
                true
            }
            Err(_) => false,
            Ok(taken) => {
                let applied = if taken.first_take {
                    pm.arm_player(player_id, taken.weapon_id, tick, true)
                } else {
                    pm.get_player_mut(player_id)
                        .is_some_and(|player| player.refill_weapon(taken.weapon_id, tick))
                };
                if applied
                    && let Some(intent) = taken.intent
                {
                    push_intent(&mut self.feed, &intent);
                }
                applied
            }
        }
    }

    fn use_power(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        player_id: &str,
        center: Xz,
        eye: Xz,
        tick: u32,
    ) -> bool {
        let can = pm
            .get_player(player_id)
            .is_some_and(|player| player.can_power_recharge(tick));
        let downed = run.zm.is_downed(player_id);
        let feed = &mut self.feed;
        let spent_ok = {
            let ledger = &mut run.ledger;
            try_power_recharge(center, eye, downed, can, &mut |cost| {
                let spent = ledger.try_spend(player_id, cost, ZombotsPointsReason::PowerRecharge);
                if spent.ok
                    && let Some(intent) = spent.intent
                {
                    push_intent(feed, &intent);
                }
                spent.ok
            })
        };
        if spent_ok.is_err() {
            return false;
        }
        if let Some(player) = pm.get_player_mut(player_id)
            && player.can_power_recharge(tick)
        {
            player.begin_ability_door_regen(tick);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn use_distractor(
        &mut self,
        run: &mut Run,
        player_id: &str,
        rack_id: &str,
        center: Xz,
        facing: Option<Xz>,
        eye: Xz,
        tick: u32,
    ) -> bool {
        let downed = run.zm.is_downed(player_id);
        let lure = distractor_lure_point(center, facing);
        let feed = &mut self.feed;
        let activated = {
            let ledger = &mut run.ledger;
            run.distractor.try_activate(
                rack_id,
                center,
                lure,
                eye,
                downed,
                tick,
                distractor_duration_ticks(),
                &mut |cost| {
                    let spent = ledger.try_spend(player_id, cost, ZombotsPointsReason::Distractor);
                    if spent.ok
                        && let Some(intent) = spent.intent
                    {
                        push_intent(feed, &intent);
                    }
                    spent.ok
                },
            )
        };
        activated.is_ok()
    }

    fn apply_intent(
        &mut self,
        pm: &mut PlayerManager,
        run: &mut Run,
        intent: &ZombotsIntent,
        tick: u32,
        fx: &mut ZombotsEffects,
    ) -> bool {
        match intent {
            ZombotsIntent::SpawnZombie { .. } => {
                self.spawn_zombie(pm, intent, tick, fx);
                false
            }
            ZombotsIntent::WaveStart { .. } => {
                push_intent(&mut self.feed, intent);
                false
            }
            ZombotsIntent::WaveCleared { .. } => {
                push_intent(&mut self.feed, intent);
                let living: Vec<String> = run
                    .zm
                    .humans()
                    .iter()
                    .filter(|id| !run.zm.is_downed(id))
                    .cloned()
                    .collect();
                for award in run.ledger.award_wave_survived(&living) {
                    push_intent(&mut self.feed, &award);
                }
                false
            }
            ZombotsIntent::RunOver { .. } => {
                push_intent(&mut self.feed, intent);
                run.distractor.clear();
                let ids = self.zombies.clone();
                for id in ids {
                    self.remove_zombie(pm, &id, &mut fx.left_bots);
                }
                pm.force_end_match(tick, Some(ZOMBOTS_ZOMBIE_TEAM), true, None).is_some()
            }
            _ => false,
        }
    }

    fn spawn_zombie(
        &mut self,
        pm: &mut PlayerManager,
        intent: &ZombotsIntent,
        tick: u32,
        fx: &mut ZombotsEffects,
    ) {
        let ZombotsIntent::SpawnZombie {
            spawn_id,
            p,
            health,
            speed_scale,
            model_scale,
            grandpa,
            tall,
            melee_damage,
            ..
        } = intent
        else {
            return;
        };
        self.zombie_seq = self.zombie_seq.saturating_add(1);
        let n = self.zombie_seq;
        let id = zombot_zombie_id(*grandpa, *tall, n);
        let name = zombot_zombie_name(n);
        let bounds = pm.collision.map.bounds;
        let yaw = zombie_arrival_yaw(bounds.min_x, bounds.max_x, bounds.min_z, bounds.max_z, p.x, p.z);
        if pm
            .add_player(id.clone(), name, ZOMBOTS_ZOMBIE_TEAM, EntityRole::Bot, tick)
            .is_none()
        {
            eprintln!("[zombots] zombie {n} could not join; the wave may stall");
            return;
        }
        if let Some(player) = pm.get_player_mut(&id) {
            // TS `spawnZombie`: no skills.
            player.clear_skills();
            player.equipment = zombie_equipment();
            if health.is_finite() && *health > 0.0 {
                player.health = *health;
                player.max_health = *health;
            }
            if speed_scale.is_finite() && *speed_scale > 0.0 {
                player.move_speed_scale = *speed_scale;
            }
            if model_scale.is_finite() && *model_scale > 0.0 {
                player.scale = *model_scale;
            }
            player.climbs_windows = true;
            player.set_melee_damage_override(Some(*melee_damage));
            player.place_at(p.x, p.z, yaw, tick);
        }
        self.zombies.push(id.clone());
        self.watch.track(&id, *p, *health, tick);
        self.pending_events.push(ZombotsEvent::ZombieSpawned {
            zombie_id: id.clone(),
            spawn_id: spawn_id.clone(),
        });
        fx.joined_bots.push(id);
    }

    fn build_hud(&self, run: &Run, events: &[ZombotsFeedEvent]) -> ZombotsHudPayload {
        let mut players = Vec::new();
        let mut revives = Vec::new();
        for id in run.zm.humans() {
            let points = nonneg_u32(run.ledger.get(id));
            let total = nonneg_u32(run.ledger.total(id));
            players.push(ZombotsHudPlayer {
                id: id.clone(),
                points,
                total_points: total,
                headshots: headshot_of(&run.headshots, id),
                downed: run.zm.is_downed(id),
            });
            if let Some((target, presses)) = run.revive.progress(id)
                && presses > 0
            {
                revives.push(ZombotsHudRevive {
                    reviver_id: id.clone(),
                    target_id: target.to_owned(),
                    presses: presses.clamp(0, 255) as u8,
                });
            }
        }
        let active = run.distractor.active_at(self.hud_tick);
        ZombotsHudPayload {
            phase: wire_phase(run.zm.phase()),
            wave: u16_sat(run.zm.wave()),
            zombies_left: u16_sat(run.zm.zombies_left()),
            next_wave_at_tick: self.wave_clock.next,
            open_door_ids: run.doors.open_ids(),
            door_paid: run
                .doors
                .paid_doors()
                .into_iter()
                .map(|paid| ZombotsDoorPaid {
                    door_id: paid.door_id,
                    paid: nonneg_u32(paid.paid),
                })
                .collect(),
            players,
            revives,
            events: events.to_vec(),
            distractor_uses: run.distractor.uses().clamp(0, 255) as u8,
            distractor_ends_at_tick: active.map(|row| row.ends_at_tick).unwrap_or(0),
            distractor_rack_id: active.map(|row| row.rack_id.clone()),
        }
    }
}

fn pad_map(mut map: DoorsMap) -> DoorsMap {
    let Some(corner) = map.spawn_corner else {
        return map;
    };
    if map.team_a.corners == [corner, corner] {
        return map;
    }
    map.team_a.corners = [corner, corner];
    map
}

fn build_plan(map: &DoorsMap) -> MapPlan {
    let layout = zombots_layout(map);
    if !layout.errors.is_empty() {
        eprintln!(
            "[zombots] map \"{}\" layout has {} error(s): {}",
            map.name,
            layout.errors.len(),
            layout.errors.first().map(String::as_str).unwrap_or("")
        );
    }
    let racks = map
        .gun_racks
        .iter()
        .map(|rack| PlannedRack {
            id: rack.id.clone(),
            center: Xz { x: rack.center.x, z: rack.center.z },
            facing: layout
                .rack_phase
                .iter()
                .find(|placed| placed.rack_id == rack.id)
                .and_then(|placed| placed.facing),
            kind: rack.weapon,
        })
        .collect();
    MapPlan {
        map_name: map.name.clone(),
        layout,
        racks,
    }
}

fn interact_racks(plan: &MapPlan) -> Vec<ZombotsInteractRack> {
    plan.racks
        .iter()
        .map(|rack| ZombotsInteractRack {
            id: rack.id.clone(),
            center: rack.center,
            facing: rack.facing,
        })
        .collect()
}

fn rack_weapon(kind: GunRackKind) -> Option<ZombotsRackWeapon> {
    match kind {
        GunRackKind::Pistol => Some(ZombotsRackWeapon::Pistol),
        GunRackKind::Rifle => Some(ZombotsRackWeapon::Rifle),
        GunRackKind::Shotgun => Some(ZombotsRackWeapon::Shotgun),
        GunRackKind::Power | GunRackKind::Distractor => None,
    }
}

fn note_headshot(rows: &mut Vec<(String, u32)>, id: &str) {
    if let Some((_, count)) = rows.iter_mut().find(|(key, _)| key == id) {
        *count = count.saturating_add(1);
    } else {
        rows.push((id.to_owned(), 1));
    }
}

fn headshot_of(rows: &[(String, u32)], id: &str) -> u32 {
    rows.iter().find(|(key, _)| key == id).map(|(_, n)| *n).unwrap_or(0)
}

fn nonneg_u32(n: i32) -> u32 {
    if n <= 0 { 0 } else { n as u32 }
}

fn u16_sat(n: u32) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn wire_phase(phase: ZombotsPhase) -> WirePhase {
    match phase {
        ZombotsPhase::Waiting => WirePhase::Waiting,
        ZombotsPhase::Intermission => WirePhase::Intermission,
        ZombotsPhase::Wave => WirePhase::Wave,
        ZombotsPhase::Over => WirePhase::Over,
    }
}

fn wire_reason(reason: ZombotsPointsReason) -> WireReason {
    match reason {
        ZombotsPointsReason::Hit => WireReason::Hit,
        ZombotsPointsReason::Kill => WireReason::Kill,
        ZombotsPointsReason::WaveSurvived => WireReason::WaveSurvived,
        ZombotsPointsReason::Door => WireReason::Door,
        ZombotsPointsReason::RevivePress => WireReason::RevivePress,
        ZombotsPointsReason::Start => WireReason::Start,
        ZombotsPointsReason::PowerRecharge => WireReason::PowerRecharge,
        ZombotsPointsReason::GunRack => WireReason::GunRack,
        ZombotsPointsReason::Distractor => WireReason::Distractor,
    }
}

fn wire_weapon(weapon: ZombotsRackWeapon) -> WireWeapon {
    match weapon {
        ZombotsRackWeapon::Pistol => WireWeapon::Pistol,
        ZombotsRackWeapon::Rifle => WireWeapon::Rifle,
        ZombotsRackWeapon::Shotgun => WireWeapon::Shotgun,
    }
}

fn push_intent(feed: &mut Vec<ZombotsFeedEvent>, intent: &ZombotsIntent) {
    let Some(event) = feed_event(intent) else {
        return;
    };
    feed.push(event);
}

fn feed_event(intent: &ZombotsIntent) -> Option<ZombotsFeedEvent> {
    match intent {
        ZombotsIntent::WaveStart { wave, zombie_count } => Some(ZombotsFeedEvent::WaveStart {
            wave: u16_sat(*wave),
            zombie_count: u16_sat(*zombie_count),
        }),
        ZombotsIntent::WaveCleared { wave } => Some(ZombotsFeedEvent::WaveCleared { wave: u16_sat(*wave) }),
        ZombotsIntent::PlayerDowned { player_id } => Some(ZombotsFeedEvent::PlayerDowned {
            player_id: player_id.clone(),
        }),
        ZombotsIntent::PlayerRevived { player_id, by, health } => Some(ZombotsFeedEvent::PlayerRevived {
            player_id: player_id.clone(),
            by: by.clone(),
            health: *health,
        }),
        ZombotsIntent::PointsChanged { player_id, points, delta, reason } => {
            Some(ZombotsFeedEvent::PointsChanged {
                player_id: player_id.clone(),
                points: nonneg_u32(*points),
                delta: *delta,
                reason: wire_reason(*reason),
            })
        }
        ZombotsIntent::DoorOpened { door_id, by } => Some(ZombotsFeedEvent::DoorOpened {
            door_id: door_id.clone(),
            by: by.clone(),
        }),
        ZombotsIntent::WeaponTaken { player_id, rack_id, weapon } => Some(ZombotsFeedEvent::WeaponTaken {
            player_id: player_id.clone(),
            rack_id: rack_id.clone(),
            weapon: wire_weapon(*weapon),
        }),
        ZombotsIntent::RackRefused { player_id, rack_id } => Some(ZombotsFeedEvent::RackRefused {
            player_id: player_id.clone(),
            rack_id: rack_id.clone(),
        }),
        ZombotsIntent::RunOver { wave_reached } => Some(ZombotsFeedEvent::RunOver {
            wave_reached: u16_sat(*wave_reached),
        }),
        ZombotsIntent::SpawnZombie { .. } => None,
    }
}

fn log_stuck(
    map_name: &str,
    wave: u32,
    action: &str,
    zombie_id: &str,
    pos: Xz,
    stats: &ZombieWatchStats,
    to_spawn: Option<&str>,
) {
    let dest = to_spawn.map(|id| format!(" -> spawn={id}")).unwrap_or_default();
    eprintln!(
        "[zombots] stuck {action} map={map_name} wave={wave} id={zombie_id} pos=({:.2},{:.2}) noProgress={:.1}s age={:.1}s relocates={}{dest}",
        pos.x,
        pos.z,
        stats.no_progress_ms * 0.001,
        stats.age_ms * 0.001,
        stats.relocates,
    );
}

/// Stand-in so an expire can mark the HUD dirty without inventing a packet.
trait HudDirtyMark {
    fn default_placeholder() -> Self;
}

impl HudDirtyMark for ZombotsHudPayload {
    fn default_placeholder() -> Self {
        Self {
            phase: WirePhase::Waiting,
            wave: 0,
            zombies_left: 0,
            next_wave_at_tick: 0,
            open_door_ids: Vec::new(),
            door_paid: Vec::new(),
            players: Vec::new(),
            revives: Vec::new(),
            events: Vec::new(),
            distractor_uses: 0,
            distractor_ends_at_tick: 0,
            distractor_rack_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zombots_map() -> DoorsMap {
        let path = doors_test_assets::map("zombots/Zombots-01");
        let raw = std::fs::read_to_string(&path).expect("read Zombots-01");
        DoorsMap::from_json_str(&raw).expect("parse Zombots-01")
    }

    #[test]
    fn each_run_collision_gets_its_own_map_revision() {
        let map = zombots_map();
        let collision = Arc::new(MapCollision::new(map, WindowBody::Human));
        let mut pm = PlayerManager::new(collision, 1);
        let mut runtime = ZombotsRuntime::new(true);
        runtime.activate(&mut pm);
        let base = default_map_revision(&pm.collision.map);
        let first = runtime.map_revision(&pm);
        assert_eq!(first, format!("{base}:run1"));
        runtime.reset_idle(&mut pm, 10);
        let second = runtime.map_revision(&pm);
        assert_eq!(second, format!("{base}:run2"));
    }

    #[test]
    fn zombies_spawn_in_the_zombie_costume() {
        let map = zombots_map();
        let collision = Arc::new(MapCollision::new(map, WindowBody::Human));
        let mut pm = PlayerManager::new(collision, 1);
        let mut runtime = ZombotsRuntime::new(true);
        runtime.activate(&mut pm);
        pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 1)
            .expect("seat");
        runtime.mark_loaded("h");
        let mut zombie = None;
        for tick in 1..(TICK_HZ * 120) {
            let fx = runtime.step(&mut pm, tick, &[]);
            if let Some(id) = fx.joined_bots.first() {
                zombie = Some(id.clone());
                break;
            }
        }
        let id = zombie.expect("wave 1 spawns a zombie");
        let p = pm.get_player(&id).expect("zombie on the roster");
        assert_eq!(p.equipment, zombie_equipment());
        assert_eq!(p.team, ZOMBOTS_ZOMBIE_TEAM);
    }

    #[test]
    fn last_human_leaving_during_the_sit_idles_the_slot() {
        let map = zombots_map();
        let collision = Arc::new(MapCollision::new(map, WindowBody::Human));
        let mut pm = PlayerManager::new(collision, 1);
        let mut runtime = ZombotsRuntime::new(true);
        runtime.activate(&mut pm);
        pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 1)
            .expect("seat");
        runtime.mark_loaded("h");
        runtime.step(&mut pm, 1, &[]);

        // Zombies win: the 30s sit is on the sim clock.
        assert!(
            pm.force_end_match(2, Some(ZOMBOTS_ZOMBIE_TEAM), true, Some(30))
                .is_some()
        );
        // Someone still watching the sit: no reset.
        assert!(!runtime.step(&mut pm, 3, &[]).then_reset);

        // The party leaves before the sit ends.
        assert!(pm.remove_player("h"));
        let fx = runtime.step(&mut pm, 4, &[]);
        assert!(fx.then_reset, "empty slot idles now, not at the sit end");
        runtime.reset_idle(&mut pm, 4);
        assert!(!pm.match_over, "the next party starts a fresh run");
        assert_eq!(pm.restart_at_tick, None);
    }

    #[test]
    fn loaded_human_joins_with_start_points_and_empty_hands() {
        let map = zombots_map();
        let collision = Arc::new(MapCollision::new(map, WindowBody::Human));
        let mut pm = PlayerManager::new(collision, 1);
        let mut runtime = ZombotsRuntime::new(true);
        runtime.activate(&mut pm);
        assert!(
            pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 1)
                .is_some()
        );
        assert_eq!(pm.get_player("h").unwrap().armed_weapons, Some(0));
        runtime.mark_loaded("h");
        let fx = runtime.step(&mut pm, 1, &[]);
        assert!(fx.begin_identity);
        let hud = runtime.welcome_hud().expect("hud");
        assert_eq!(hud.phase, WirePhase::Intermission);
        assert_eq!(hud.players.len(), 1);
        assert_eq!(hud.players[0].points, nonneg_u32(ZOMBOTS_TUNING.points.start));
        assert!(hud.next_wave_at_tick > 1);
        assert!(runtime.lure().is_none());
    }
}
