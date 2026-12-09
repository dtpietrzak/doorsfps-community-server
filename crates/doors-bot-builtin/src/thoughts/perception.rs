//! Port of `thoughts/perception/helpers/perception.ts`.

use crate::combat::{
    BOT_FULL_LOS_EVERY_TICKS, are_hostile, bot_cadence_work_tick, bot_work_slot,
    can_sense_player, is_hidden_by_glitch, pick_combat_aim_point,
};
use crate::nav::{enemy_door_target, own_door_target};
use crate::player::Player;
use crate::view::WorldView;
use doors_math::distance2;
use doors_sim::constants::{MOVE_CROUCH_EYE, MOVE_STAND_EYE};
use doors_world::yaw_pole::{yaw_pole_belly_y, yaw_pole_los_query};
use doors_world::{MapCollision, Vec2, Vec3};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub struct PerceivedPlayer<'a> {
    pub player: &'a Player,
    pub dist: f64,
    pub aim: Option<Vec3>,
}

#[derive(Debug, Clone, Copy)]
pub struct HuntGoalPose {
    pub x: f64,
    pub z: f64,
}

pub struct Perception<'a> {
    pub own_door: Vec2,
    pub enemy_door: Vec2,
    pub dist_to_own_door: f64,
    pub dist_to_enemy_door: f64,
    pub hostiles: Vec<PerceivedPlayer<'a>>,
    pub sensed_hostiles: Vec<PerceivedPlayer<'a>>,
    pub nearest_hunt_goal: Option<HuntGoalPose>,
    los_memo: YawPoleLosMemo<'a>,
}

impl Perception<'_> {
    pub fn nearest_hostile(&self) -> Option<&PerceivedPlayer<'_>> {
        self.hostiles.first()
    }

    pub fn nearest_sensed_hostile(&self) -> Option<&PerceivedPlayer<'_>> {
        self.sensed_hostiles.first()
    }

    /// Memoized `blocksYawPoleLos`.
    pub fn blocks_yaw_pole_los(&self, ox: f64, oz: f64, tx: f64, tz: f64) -> bool {
        self.los_memo.blocks(ox, oz, tx, tz)
    }
}

/// `wallBlocksYawPoleLos`: full-wall LOS block at navel height.
pub fn wall_blocks_yaw_pole_los(
    collision: &MapCollision,
    ox: f64,
    oz: f64,
    tx: f64,
    tz: f64,
    crouch: bool,
    eye_y: Option<f64>,
) -> bool {
    let Some(q) = yaw_pole_los_query(ox, oz, tx, tz) else {
        return false;
    };
    let belly = yaw_pole_belly_y(crouch, eye_y, MOVE_STAND_EYE, MOVE_CROUCH_EYE);
    collision
        .raycast_full_solid(Vec3::new(ox, belly, oz), Vec3::new(q.dir_x, 0.0, q.dir_z), q.range)
        .is_some()
}

fn quantize(v: f64) -> i32 {
    // `(v * 4 + (v >= 0 ? 0.5 : -0.5)) | 0`
    let t = v * 4.0 + if v >= 0.0 { 0.5 } else { -0.5 };
    js_to_int32(t)
}

/// ECMAScript ToInt32.
pub fn js_to_int32(v: f64) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    let t = v.trunc();
    let m = t.rem_euclid(4_294_967_296.0);
    (m as u32) as i32
}

struct YawPoleLosMemo<'a> {
    collision: &'a MapCollision,
    crouch: bool,
    eye_y: f64,
    cache: RefCell<HashMap<(i32, i32, i32, i32), bool>>,
}

impl YawPoleLosMemo<'_> {
    fn blocks(&self, ox: f64, oz: f64, tx: f64, tz: f64) -> bool {
        let key = (quantize(ox), quantize(oz), quantize(tx), quantize(tz));
        if let Some(hit) = self.cache.borrow().get(&key) {
            return *hit;
        }
        let blocked = wall_blocks_yaw_pole_los(self.collision, ox, oz, tx, tz, self.crouch, Some(self.eye_y));
        self.cache.borrow_mut().insert(key, blocked);
        blocked
    }
}

/// `buildBotPerception(view, { staggerSense: true, lockTargetId })`.
pub fn build_bot_perception<'a>(view: &WorldView<'a>, lock_target_id: &str) -> Perception<'a> {
    let me = view.me;
    let own_door = own_door_target(view.map, me.team);
    let enemy_door = enemy_door_target(view.map, me.team);
    let dist_to_own_door = distance2(me.x - own_door.x, me.z - own_door.z);
    let dist_to_enemy_door = distance2(me.x - enemy_door.x, me.z - enemy_door.z);
    let mut hostiles: Vec<PerceivedPlayer<'a>> = Vec::new();
    let mut sensed: Vec<PerceivedPlayer<'a>> = Vec::new();
    let prefer_agents = !me.is_agent;
    let mut nearest_hunt_goal = None;
    let mut best_hunt_d2 = 1e30;
    let players: &'a [Player] = view.players;
    for p in players {
        if !p.alive || p.id == me.id || is_hidden_by_glitch(p) {
            continue;
        }
        if if prefer_agents { p.is_agent } else { !p.is_agent } {
            let dx = p.x - me.x;
            let dz = p.z - me.z;
            let d2 = dx * dx + dz * dz;
            if d2 < best_hunt_d2 {
                best_hunt_d2 = d2;
                nearest_hunt_goal = Some(HuntGoalPose { x: p.x, z: p.z });
            }
        }
        if !are_hostile(me, p) {
            continue;
        }
        let dist = distance2(p.x - me.x, p.z - me.z);
        hostiles.push(PerceivedPlayer { player: p, dist, aim: None });
    }
    for i in 1..hostiles.len() {
        let cur = hostiles[i];
        let mut j = i;
        while j > 0 && hostiles[j - 1].dist > cur.dist {
            hostiles[j] = hostiles[j - 1];
            j -= 1;
        }
        hostiles[j] = cur;
    }
    let every = BOT_FULL_LOS_EVERY_TICKS;
    let work_tick = bot_cadence_work_tick(view.tick);
    let full_sense = work_tick % every == bot_work_slot(&me.id, every);
    let nearest_id = hostiles.first().map(|h| h.player.id.clone());
    for entry in &hostiles {
        let always = (!lock_target_id.is_empty() && entry.player.id == lock_target_id)
            || nearest_id.as_deref() == Some(entry.player.id.as_str());
        if !full_sense && !always {
            continue;
        }
        if can_sense_player(view.collision, me, entry.player, true) {
            let eye = Vec3::new(me.x, me.y, me.z);
            let aim = pick_combat_aim_point(view.collision, eye, entry.player);
            sensed.push(PerceivedPlayer { player: entry.player, dist: entry.dist, aim });
        }
    }
    Perception {
        own_door,
        enemy_door,
        dist_to_own_door,
        dist_to_enemy_door,
        hostiles,
        sensed_hostiles: sensed,
        nearest_hunt_goal,
        los_memo: YawPoleLosMemo {
            collision: view.collision,
            crouch: me.crouch,
            eye_y: me.y,
            cache: RefCell::new(HashMap::new()),
        },
    }
}
