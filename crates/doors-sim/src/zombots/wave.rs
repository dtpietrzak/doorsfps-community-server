//! Wave rules. Intents only: no bot spawn and no clock read.
//! Spawn spread is one `rng` draw per wave, then round-robin.

use std::collections::HashSet;

use doors_math::{floor, min, round};

use super::tuning::ZOMBOTS_TUNING;
use super::types::{ZombotsEvent, ZombotsIntent, ZombotsPhase, ZombotsSpawnPoint};

/// Fields the wave machine reads. A test may change a copy. The stock
/// numbers still live only in [`ZOMBOTS_TUNING`].
#[derive(Debug, Clone)]
pub struct ZombotsMatchTuning {
    pub players_min: i32,
    pub players_max: i32,
    pub first_intermission_ms: f64,
    pub intermission_ms: f64,
    pub spawn_interval_ms: f64,
    pub base_count: f64,
    pub growth_per_wave: f64,
    pub player_count_multiplier: Vec<f64>,
    pub max_alive: i32,
    pub step_every_waves: f64,
    pub base_health: f64,
    pub health_per_step: f64,
    pub base_speed_scale: f64,
    pub speed_scale_per_step: f64,
    pub max_speed_scale: f64,
    pub base_melee_damage: f64,
    pub melee_damage_per_step: f64,
    pub mini_every: i32,
    pub mini_model_scale: f64,
    pub mini_speed_multiplier: f64,
    pub grandpa_every: i32,
    pub grandpa_speed_multiplier: f64,
    pub grandpa_health_multiplier: f64,
    pub tall_every: i32,
    pub tall_walk_speed_multiplier: f64,
}

impl ZombotsMatchTuning {
    pub fn stock() -> Self {
        let t = &ZOMBOTS_TUNING;
        Self {
            players_min: t.players.min,
            players_max: t.players.max,
            first_intermission_ms: t.timing.first_intermission_ms,
            intermission_ms: t.timing.intermission_ms,
            spawn_interval_ms: t.timing.spawn_interval_ms,
            base_count: t.waves.base_count,
            growth_per_wave: t.waves.growth_per_wave,
            player_count_multiplier: t.waves.player_count_multiplier.to_vec(),
            max_alive: t.waves.max_alive,
            step_every_waves: t.waves.step_every_waves,
            base_health: t.zombie.base_health,
            health_per_step: t.zombie.health_per_step,
            base_speed_scale: t.zombie.base_speed_scale,
            speed_scale_per_step: t.zombie.speed_scale_per_step,
            max_speed_scale: t.zombie.max_speed_scale,
            base_melee_damage: t.zombie.base_melee_damage,
            melee_damage_per_step: t.zombie.melee_damage_per_step,
            mini_every: t.zombie.mini_every,
            mini_model_scale: t.zombie.mini_model_scale,
            mini_speed_multiplier: t.zombie.mini_speed_multiplier,
            grandpa_every: t.zombie.grandpa_every,
            grandpa_speed_multiplier: t.zombie.grandpa_speed_multiplier,
            grandpa_health_multiplier: t.zombie.grandpa_health_multiplier,
            tall_every: t.zombie.tall_every,
            tall_walk_speed_multiplier: t.zombie.tall_walk_speed_multiplier,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZombotsWavePlan {
    pub wave: u32,
    pub humans: u32,
    pub count: u32,
    pub step: u32,
    pub health: f64,
    pub speed_scale: f64,
    pub melee_damage: f64,
}

pub fn zombots_wave_plan(wave: f64, humans: f64, tuning: &ZombotsMatchTuning) -> ZombotsWavePlan {
    let w = clamped_wave(wave);
    let h = clamped_human_count(humans, tuning);
    let mult = multiplier_for(h, tuning);
    let raw = (tuning.base_count + tuning.growth_per_wave * f64::from(w.saturating_sub(1))) * mult;
    let rounded = round(raw);
    let count = if rounded > 0.0 { rounded as u32 } else { 0 };
    let every = tuning.step_every_waves;
    let step = if every > 0.0 {
        floor(f64::from(w.saturating_sub(1)) / every) as u32
    } else {
        0
    };
    let speed = min(
        tuning.max_speed_scale,
        tuning.base_speed_scale + tuning.speed_scale_per_step * f64::from(step),
    );
    ZombotsWavePlan {
        wave: w,
        humans: h,
        count,
        step,
        health: tuning.base_health + tuning.health_per_step * f64::from(step),
        speed_scale: speed,
        melee_damage: tuning.base_melee_damage + tuning.melee_damage_per_step * f64::from(step),
    }
}

pub struct ZombotsMatch {
    spawns: Vec<ZombotsSpawnPoint>,
    rng: Box<dyn FnMut() -> f64>,
    tuning: ZombotsMatchTuning,
    phase: ZombotsPhase,
    wave: u32,
    intermission_left_ms: f64,
    wave_plan: Option<ZombotsWavePlan>,
    humans: Vec<String>,
    downed: HashSet<String>,
    pending: u32,
    remaining: u32,
    alive: HashSet<String>,
    dead: HashSet<String>,
    spawn_wait_ms: f64,
    cursor: u32,
    cursor_ready: bool,
    spawn_seq: u32,
}

impl ZombotsMatch {
    pub fn new(
        zombie_spawns: Vec<ZombotsSpawnPoint>,
        rng: Box<dyn FnMut() -> f64>,
        tuning: Option<ZombotsMatchTuning>,
    ) -> Self {
        Self {
            spawns: zombie_spawns,
            rng,
            tuning: tuning.unwrap_or_else(ZombotsMatchTuning::stock),
            phase: ZombotsPhase::Waiting,
            wave: 0,
            intermission_left_ms: 0.0,
            wave_plan: None,
            humans: Vec::new(),
            downed: HashSet::new(),
            pending: 0,
            remaining: 0,
            alive: HashSet::new(),
            dead: HashSet::new(),
            spawn_wait_ms: 0.0,
            cursor: 0,
            cursor_ready: false,
            spawn_seq: 0,
        }
    }

    pub const fn phase(&self) -> ZombotsPhase {
        self.phase
    }

    pub const fn wave(&self) -> u32 {
        self.wave
    }

    pub fn zombies_left(&self) -> u32 {
        if self.phase != ZombotsPhase::Wave {
            return 0;
        }
        self.remaining + self.pending + self.alive.len() as u32
    }

    pub fn ms_until_next_wave(&self) -> f64 {
        if self.phase != ZombotsPhase::Intermission {
            return 0.0;
        }
        self.intermission_left_ms.max(0.0)
    }

    pub fn humans(&self) -> &[String] {
        &self.humans
    }

    pub fn is_downed(&self, id: &str) -> bool {
        self.downed.contains(id)
    }

    pub fn downed_ids(&self) -> impl Iterator<Item = &str> {
        self.downed.iter().map(String::as_str)
    }

    /// No effect once the run is over, or if that human is not down.
    pub fn mark_revived(&mut self, player_id: &str) {
        if self.phase == ZombotsPhase::Over {
            return;
        }
        self.downed.remove(player_id);
    }

    pub fn tick(
        &mut self,
        dt_ms: f64,
        events: &[ZombotsEvent],
        spawn_gate: &dyn Fn(&str) -> bool,
    ) -> Vec<ZombotsIntent> {
        let mut intents = Vec::new();
        if self.phase == ZombotsPhase::Over {
            return intents;
        }
        for event in events {
            self.apply_event(event, &mut intents);
            if self.phase == ZombotsPhase::Over {
                return intents;
            }
        }
        self.advance(if dt_ms > 0.0 { dt_ms } else { 0.0 }, spawn_gate, &mut intents);
        intents
    }

    fn apply_event(&mut self, event: &ZombotsEvent, intents: &mut Vec<ZombotsIntent>) {
        if self.phase == ZombotsPhase::Over {
            return;
        }
        match event {
            ZombotsEvent::PlayerJoined { player_id } => self.on_joined(player_id),
            ZombotsEvent::PlayerLeft { player_id } => self.on_left(player_id, intents),
            ZombotsEvent::PlayerDowned { player_id } => self.on_downed(player_id, intents),
            ZombotsEvent::ZombieSpawned { zombie_id, .. } => self.on_spawned(zombie_id),
            ZombotsEvent::ZombieKilled { zombie_id, .. } => self.on_killed(zombie_id, intents),
            ZombotsEvent::ZombieHit { .. } => {}
        }
    }

    fn on_joined(&mut self, player_id: &str) {
        if self.humans.iter().any(|id| id == player_id) {
            return;
        }
        self.humans.push(player_id.to_owned());
        if self.phase == ZombotsPhase::Waiting {
            self.phase = ZombotsPhase::Intermission;
            self.intermission_left_ms = self.tuning.first_intermission_ms;
        }
    }

    fn on_left(&mut self, player_id: &str, intents: &mut Vec<ZombotsIntent>) {
        let Some(index) = self.humans.iter().position(|id| id == player_id) else {
            return;
        };
        self.humans.remove(index);
        self.downed.remove(player_id);
        if self.phase == ZombotsPhase::Waiting {
            return;
        }
        if self.humans.is_empty() || self.all_humans_downed() {
            self.end_run(intents);
        }
    }

    fn on_downed(&mut self, player_id: &str, intents: &mut Vec<ZombotsIntent>) {
        if !self.humans.iter().any(|id| id == player_id) || self.downed.contains(player_id) {
            return;
        }
        self.downed.insert(player_id.to_owned());
        // The match itself does not emit playerDowned. The runtime does,
        // from the same event, before or after this call. Wipe is the intent.
        if self.all_humans_downed() {
            self.end_run(intents);
        }
    }

    fn on_spawned(&mut self, zombie_id: &str) {
        if self.phase != ZombotsPhase::Wave {
            return;
        }
        if self.alive.contains(zombie_id) || self.dead.contains(zombie_id) || self.pending == 0 {
            return;
        }
        self.pending -= 1;
        self.alive.insert(zombie_id.to_owned());
    }

    fn on_killed(&mut self, zombie_id: &str, intents: &mut Vec<ZombotsIntent>) {
        if self.phase != ZombotsPhase::Wave || !self.alive.remove(zombie_id) {
            return;
        }
        self.dead.insert(zombie_id.to_owned());
        if self.remaining > 0 || self.pending > 0 || !self.alive.is_empty() {
            return;
        }
        self.clear_wave(intents);
    }

    fn clear_wave(&mut self, intents: &mut Vec<ZombotsIntent>) {
        intents.push(ZombotsIntent::WaveCleared { wave: self.wave });
        self.phase = ZombotsPhase::Intermission;
        self.intermission_left_ms = self.tuning.intermission_ms;
        self.wave_plan = None;
        self.remaining = 0;
        self.pending = 0;
        self.spawn_wait_ms = 0.0;
        self.alive.clear();
        self.dead.clear();
    }

    fn end_run(&mut self, intents: &mut Vec<ZombotsIntent>) {
        if self.phase == ZombotsPhase::Over {
            return;
        }
        let wave_reached = self.wave;
        self.phase = ZombotsPhase::Over;
        intents.push(ZombotsIntent::RunOver { wave_reached });
    }

    fn all_humans_downed(&self) -> bool {
        if self.humans.is_empty() {
            return false;
        }
        self.humans.iter().all(|id| self.downed.contains(id))
    }

    fn advance(&mut self, mut time: f64, spawn_gate: &dyn Fn(&str) -> bool, intents: &mut Vec<ZombotsIntent>) {
        if self.phase == ZombotsPhase::Intermission {
            if time < self.intermission_left_ms {
                self.intermission_left_ms -= time;
                return;
            }
            time -= self.intermission_left_ms;
            self.intermission_left_ms = 0.0;
            self.begin_wave(intents);
        }
        if self.phase == ZombotsPhase::Wave {
            self.spawn_during(time, spawn_gate, intents);
        }
    }

    fn begin_wave(&mut self, intents: &mut Vec<ZombotsIntent>) {
        if self.humans.is_empty() || self.all_humans_downed() {
            self.end_run(intents);
            return;
        }
        self.wave += 1;
        self.phase = ZombotsPhase::Wave;
        let plan = zombots_wave_plan(f64::from(self.wave), self.humans.len() as f64, &self.tuning);
        self.remaining = plan.count;
        self.pending = 0;
        self.spawn_wait_ms = 0.0;
        self.cursor = 0;
        self.cursor_ready = false;
        self.alive.clear();
        self.dead.clear();
        intents.push(ZombotsIntent::WaveStart {
            wave: self.wave,
            zombie_count: plan.count,
        });
        self.wave_plan = Some(plan);
    }

    fn spawn_during(
        &mut self,
        mut time: f64,
        spawn_gate: &dyn Fn(&str) -> bool,
        intents: &mut Vec<ZombotsIntent>,
    ) {
        let interval = self.tuning.spawn_interval_ms;
        while self.phase == ZombotsPhase::Wave {
            if self.spawn_wait_ms > 0.0 {
                if time < self.spawn_wait_ms {
                    self.spawn_wait_ms -= time;
                    return;
                }
                time -= self.spawn_wait_ms;
                self.spawn_wait_ms = 0.0;
            }
            if !self.emit_spawn(spawn_gate, intents) {
                return;
            }
            if interval > 0.0 {
                self.spawn_wait_ms = interval;
            }
        }
    }

    fn emit_spawn(&mut self, spawn_gate: &dyn Fn(&str) -> bool, intents: &mut Vec<ZombotsIntent>) -> bool {
        let Some(plan) = self.wave_plan.clone() else {
            return false;
        };
        if self.remaining == 0 {
            return false;
        }
        if self.pending + self.alive.len() as u32 >= self.tuning.max_alive as u32 {
            return false;
        }
        let pool = self.spawn_pool(spawn_gate);
        if pool.is_empty() {
            return false;
        }
        let index = self.next_spawn_index(pool.len());
        let spawn = pool[index].clone();
        self.remaining -= 1;
        self.pending += 1;
        self.spawn_seq += 1;
        let seq = self.spawn_seq;
        let mini_every = self.tuning.mini_every;
        let is_mini = mini_every > 0 && seq.is_multiple_of(mini_every as u32);
        let grandpa_every = self.tuning.grandpa_every;
        let is_grandpa = !is_mini && grandpa_every > 0 && seq.is_multiple_of(grandpa_every as u32);
        let tall_every = self.tuning.tall_every;
        let is_tall = !is_mini && !is_grandpa && tall_every > 0 && seq.is_multiple_of(tall_every as u32);
        let speed_scale = if is_mini {
            plan.speed_scale * self.tuning.mini_speed_multiplier
        } else if is_grandpa {
            plan.speed_scale * self.tuning.grandpa_speed_multiplier
        } else if is_tall {
            plan.speed_scale * self.tuning.tall_walk_speed_multiplier
        } else {
            plan.speed_scale
        };
        let health = if is_grandpa {
            round(plan.health * self.tuning.grandpa_health_multiplier)
        } else {
            plan.health
        };
        let model_scale = if is_mini { self.tuning.mini_model_scale } else { 1.0 };
        intents.push(ZombotsIntent::SpawnZombie {
            wave: self.wave,
            spawn_id: spawn.id,
            p: spawn.p,
            health,
            speed_scale,
            model_scale,
            grandpa: is_grandpa,
            tall: is_tall,
            melee_damage: plan.melee_damage,
        });
        true
    }

    fn spawn_pool(&self, spawn_gate: &dyn Fn(&str) -> bool) -> Vec<ZombotsSpawnPoint> {
        let open: Vec<ZombotsSpawnPoint> = self
            .spawns
            .iter()
            .filter(|spawn| spawn_gate(&spawn.id))
            .cloned()
            .collect();
        if open.is_empty() { self.spawns.clone() } else { open }
    }

    fn next_spawn_index(&mut self, pool_length: usize) -> usize {
        if !self.cursor_ready {
            let mut offset = floor((self.rng)() * pool_length as f64) as i32;
            if offset < 0 {
                offset = 0;
            }
            if offset >= pool_length as i32 {
                offset = pool_length as i32 - 1;
            }
            self.cursor = offset as u32;
            self.cursor_ready = true;
        }
        let index = (self.cursor as usize) % pool_length;
        self.cursor += 1;
        index
    }
}

fn clamped_wave(wave: f64) -> u32 {
    let n = floor(wave) as i32;
    if n < 1 { 1 } else { n as u32 }
}

fn clamped_human_count(humans: f64, tuning: &ZombotsMatchTuning) -> u32 {
    let n = floor(humans) as i32;
    let lo = tuning.players_min;
    let hi = tuning.players_max;
    let clamped = if hi < lo || n < lo {
        lo
    } else if n > hi {
        hi
    } else {
        n
    };
    clamped.max(0) as u32
}

fn multiplier_for(humans: u32, tuning: &ZombotsMatchTuning) -> f64 {
    let table = &tuning.player_count_multiplier;
    if table.is_empty() {
        return 1.0;
    }
    let mut index = humans as i32 - 1;
    if index < 0 {
        index = 0;
    }
    if index >= table.len() as i32 {
        index = table.len() as i32 - 1;
    }
    table[index as usize]
}
