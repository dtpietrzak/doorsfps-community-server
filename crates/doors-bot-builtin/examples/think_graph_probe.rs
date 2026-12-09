//! Rust side of the courtyard probe parity (`thinkGraphProbeQueries.ts`
//! `runThinkGraphProbe`): RNG stream, work slots, collision resolve / rays /
//! wall cover, line of sight + sensing, and team A yaw poles on Courtyard.
//! The map is built straight from `Courtyard.doors.json`, the same source
//! bot-official's generator turns into `courtyardProbeMap.ts`. The output is
//! `encodeThinkGraphProbeResult`'s byte format, so the harness
//! (`engine/tests/think_graph_probe_parity.ts`) compares bytes.
//!
//! Usage: cargo run -p doors-bot-builtin --example think_graph_probe -- <out.bin>

use doors_bot_builtin::combat::{bot_work_slot, can_sense_player, has_line_of_sight};
use doors_bot_builtin::nav::has_adjacent_wall_cover;
use doors_bot_builtin::player::Player;
use doors_bot_builtin::rng::BotRng;
use doors_bot_protocol::{BotTeam, GlitchVisibility};
use doors_sim::weapons::get_weapon;
use doors_world::wall_corners::recompute_wall_corners;
use doors_world::yaw_pole::{YawPoleMap, YawPoleTeam, poles_for_team};
use doors_world::{DoorsMap, MapCollision, PLAYER_RADIUS, STAND_COLLISION_HEIGHT, Vec3, WindowBody};

const MISS: f64 = -1.0;
const EYE_Y: f64 = 1.7;

fn probe_player(id: &str, team: BotTeam, x: f64, z: f64) -> Player {
    Player {
        id: id.to_owned(),
        team,
        alive: true,
        health: 100.0,
        x,
        y: EYE_Y,
        z,
        yaw: 0.0,
        pitch: 0.0,
        crouch: false,
        on_ground: true,
        spawned_at_tick: 10,
        sprint_stamina: 1.0,
        velocity_x: 0.0,
        velocity_y: 0.0,
        velocity_z: 0.0,
        move_yaw: None,
        last_shot_at_tick: 0.0,
        is_agent: false,
        is_bot: true,
        match_player: false,
        glitch_state: GlitchVisibility::None,
        weapon_id: 1,
        weapon: get_weapon(1),
        ammo_in_mag: 30,
        spare_clips: 3,
        reloading: false,
        weapons: Vec::new(),
        skills: Vec::new(),
        unlimited_ammo: true,
        is_downed: false,
    }
}

struct Out(Vec<u8>);

impl Out {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
}

fn collision_sample(c: &MapCollision, out: &mut Vec<[f64; 7]>, qx: f64, qz: f64) {
    let r = c.resolve_position(qx, qz, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
    let origin = Vec3::new(qx, EYE_Y, qz);
    out.push([
        qx,
        qz,
        r.x,
        r.z,
        c.raycast_solid(origin, Vec3::new(0.0, 0.0, 1.0), 8.0).unwrap_or(MISS),
        c.raycast_full_solid(origin, Vec3::new(1.0, 0.0, 0.0), 8.0).unwrap_or(MISS),
        if has_adjacent_wall_cover(c, qx, qz) { 1.0 } else { 0.0 },
    ]);
}

fn los_pair(c: &MapCollision, out: &mut Vec<[f64; 2]>, ax: f64, az: f64, bx: f64, bz: f64) {
    let me = probe_player("bot-a", BotTeam::A, ax, az);
    let other = probe_player("bot-b", BotTeam::B, bx, bz);
    out.push([
        if has_line_of_sight(c, Vec3::new(ax, EYE_Y, az), Vec3::new(bx, EYE_Y, bz)) { 1.0 } else { 0.0 },
        if can_sense_player(c, &me, &other, true) { 1.0 } else { 0.0 },
    ]);
}

fn main() {
    let out_path = std::env::args().nth(1).expect("usage: think_graph_probe <out.bin>");
    let json_path = doors_test_assets::map("arena/Courtyard");
    let mut map = DoorsMap::from_json_str(&std::fs::read_to_string(json_path).expect("read Courtyard"))
        .expect("parse Courtyard");
    if map.wall_corners.is_empty() {
        map.wall_corners = recompute_wall_corners(&map, None);
    }
    let mut c = MapCollision::new(map, WindowBody::Human);
    c.use_bot_engine_math();

    let mut o = Out(Vec::new());
    o.u32(0x5448_4731);

    let mut rng = BotRng::from_state(1234);
    o.u32(1024);
    for _ in 0..1024 {
        let value = rng.next();
        o.f64(f64::from(rng.state));
        o.f64(value);
    }

    let ids = ["bot", "bot2", "bot:raid-1"];
    let periods = [2.0, 3.0, 4.0, 10.0];
    o.u32((ids.len() * periods.len()) as u32);
    for id in ids {
        for p in periods {
            o.u32(p as u32);
            o.u32(bot_work_slot(id, p) as u32);
        }
    }

    let mut samples = Vec::new();
    let mut z = -19.0;
    while z <= 19.0 {
        let mut x = -19.0;
        while x <= 19.0 {
            collision_sample(&c, &mut samples, x, z);
            x += 2.0;
        }
        z += 2.0;
    }
    for (x, z) in [(0.0, 4.5), (0.0, 5.5), (2.45, 5.0), (-2.45, 5.0), (0.0, 4.0), (7.5, -0.4), (8.4, 0.4), (0.0, -1.0)] {
        collision_sample(&c, &mut samples, x, z);
    }
    o.u32(samples.len() as u32);
    for s in &samples {
        for v in s {
            o.f64(*v);
        }
    }

    let mut los = Vec::new();
    los_pair(&c, &mut los, 0.0, -15.0, 1.0, -12.0);
    los_pair(&c, &mut los, 0.0, 3.0, 0.0, 7.0);
    los_pair(&c, &mut los, 0.0, -15.0, 1.0, -12.0);
    los_pair(&c, &mut los, 5.0, -8.0, -5.0, -8.0);
    o.u32(los.len() as u32);
    for s in &los {
        o.f64(s[0]);
        o.f64(s[1]);
    }

    let (wall, door) = poles_for_team(
        &YawPoleMap {
            bounds: c.map.bounds,
            team_a: Some(c.map.team_a),
            team_b: Some(c.map.team_b),
            wall_corners: &c.map.wall_corners,
        },
        YawPoleTeam::A,
    );
    o.u32(wall.len() as u32);
    o.u32(door.len() as u32);
    for p in wall.iter().chain(&door) {
        o.f64(p.x);
        o.f64(p.z);
    }
    std::fs::write(&out_path, &o.0).expect("write probe");
}
