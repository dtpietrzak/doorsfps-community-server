//! Protocol v5 binary frame encoder/decoder matching `server-community/bots/spec/src/protocol/pipeline.ts`.

use crate::model::{
    BOT_THINK_MAX_FRAME_BYTES, BodyKind, BotRole, BotShardEntry, BotTeam, ObjectiveDirective, BOT_THINK_PROTOCOL_VERSION, BOT_THINK_WIRE_VERSION, BotDecision,
    BotDefinition, BotInputIntent, BotLookSample, GlitchVisibility, MoveYaw, PlayerSnapshot,
    ReadyAction, SkillSnapshot, ThinkBatchInput, ThinkBatchOutput, ThinkFrame,
    WeaponInventorySnapshot, WeaponSnapshot,
};
use doors_world::{
    BotHint, BotHintTeam, DoorsMap, EdgeId, MAP_FORMAT_VERSION, MapBounds, MapMirrorMode,
    SlidingDoor, TeamSide, Vec2, Wall, WallKind, Window,
};

const MAGIC: [u8; 2] = [0x42, 0x50]; // "BP"
const NULL_I32: i32 = i32::MIN;

pub const REQUEST_HELLO: u8 = 17;
pub const REQUEST_LOAD_MAP: u8 = 18;
pub const REQUEST_SYNCHRONIZE_BOTS: u8 = 19;
pub const REQUEST_THINK_BATCH: u8 = 20;
pub const REQUEST_SHUTDOWN: u8 = 21;

pub const RESPONSE_HELLO: u8 = 81;
pub const RESPONSE_ACKNOWLEDGEMENT: u8 = 82;
pub const RESPONSE_THINK_BATCH: u8 = 83;
pub const RESPONSE_ERROR: u8 = 84;

const FRAME_OPEN_SLIDING_DOORS: u8 = 2;
const FRAME_ZOMBIE_LURE: u8 = 4;
const FRAME_COMBAT_DELAY: u8 = 8;
const FRAME_DOOR_PUSH: u8 = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum PipelineResponse {
    Hello {
        request_id: u32,
        protocol_version: u16,
        engine_version: String,
    },
    Acknowledgement {
        request_id: u32,
        accepted: bool,
    },
    ThinkBatch {
        request_id: u32,
        output: ThinkBatchOutput,
    },
    Error {
        request_id: u32,
        code: String,
        message: String,
        recoverable: bool,
    },
}

impl PipelineResponse {
    pub fn request_id(&self) -> u32 {
        match self {
            Self::Hello { request_id, .. }
            | Self::Acknowledgement { request_id, .. }
            | Self::ThinkBatch { request_id, .. }
            | Self::Error { request_id, .. } => *request_id,
        }
    }
}

struct WireWriter {
    buf: Vec<u8>,
}

impl WireWriter {
    fn new(kind: u8, request_id: u32) -> Self {
        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(&[0u8; 4]); // placeholder for payload length
        buf.extend_from_slice(&MAGIC);
        buf.push(BOT_THINK_WIRE_VERSION);
        buf.push(kind);
        buf.extend_from_slice(&request_id.to_le_bytes());
        Self { buf }
    }

    fn finish(mut self) -> Vec<u8> {
        let payload_len = (self.buf.len() - 4) as u32;
        self.buf[0..4].copy_from_slice(&payload_len.to_le_bytes());
        self.buf
    }

    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn string(&mut self, s: &str) {
        let raw = s.as_bytes();
        let n = raw.len().min(u16::MAX as usize);
        self.u16(n as u16);
        self.buf.extend_from_slice(&raw[..n]);
    }

    fn point(&mut self, p: Vec2) {
        self.f64(p.x);
        self.f64(p.z);
    }
}

struct WireReader<'a> {
    data: &'a [u8],
    at: usize,
    ok: bool,
}

impl<'a> WireReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            ok: true,
        }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if !self.ok || self.at + n > self.data.len() {
            self.ok = false;
            return None;
        }
        let s = &self.data[self.at..self.at + n];
        self.at += n;
        Some(s)
    }

    fn u8(&mut self) -> u8 {
        self.take(1).map_or(0, |s| s[0])
    }

    fn bool(&mut self) -> bool {
        self.u8() != 0
    }

    fn u16(&mut self) -> u16 {
        self.take(2)
            .map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
    }

    fn u32(&mut self) -> u32 {
        self.take(4)
            .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn i32(&mut self) -> i32 {
        self.take(4)
            .map_or(0, |s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn point(&mut self) -> Vec2 {
        let x = self.f64();
        let z = self.f64();
        Vec2::new(x, z)
    }

    fn f64(&mut self) -> f64 {
        self.take(8).map_or(0.0, |s| {
            f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
    }

    fn string(&mut self) -> String {
        let n = usize::from(self.u16());
        self.take(n)
            .map_or_else(String::new, |s| String::from_utf8_lossy(s).into_owned())
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.at)
    }
}

fn hint_team_byte(team: BotHintTeam) -> u8 {
    match team {
        BotHintTeam::A => 0,
        BotHintTeam::B => 1,
    }
}

fn edge_byte(edge: EdgeId) -> u8 {
    match edge {
        EdgeId::South => 0,
        EdgeId::East => 1,
        EdgeId::North => 2,
        EdgeId::West => 3,
    }
}

fn wall_kind_byte(kind: WallKind) -> u8 {
    match kind {
        WallKind::Full => 0,
        WallKind::Half => 1,
        WallKind::Float => 2,
    }
}

pub fn encode_hello_request(request_id: u32, client_name: &str) -> Vec<u8> {
    let mut w = WireWriter::new(REQUEST_HELLO, request_id);
    w.u16(BOT_THINK_PROTOCOL_VERSION);
    w.string(client_name);
    w.finish()
}

pub fn encode_load_map_request(request_id: u32, revision: &str, map: &DoorsMap) -> Vec<u8> {
    let mut w = WireWriter::new(REQUEST_LOAD_MAP, request_id);
    w.string(&map.name);
    w.string(revision);
    w.u16(u16::from(map.version));
    w.f64(map.bounds.min_x);
    w.f64(map.bounds.max_x);
    w.f64(map.bounds.min_z);
    w.f64(map.bounds.max_z);
    for side in [map.team_a, map.team_b] {
        w.u8(edge_byte(side.edge));
        w.f64(side.door_half_width);
        w.f64(side.spawn_radius);
    }
    w.u32(map.walls.len() as u32);
    for wall in &map.walls {
        w.string(&wall.id);
        w.point(wall.a);
        w.point(wall.b);
        w.u8(wall_kind_byte(wall.kind));
    }
    w.u32(map.wall_corners.len() as u32);
    for &c in &map.wall_corners {
        w.point(c);
    }
    let mut nudges = Vec::new();
    let mut camps = Vec::new();
    let mut sprints = Vec::new();
    let mut spawns = Vec::new();
    let mut stuck = Vec::new();
    for hint in &map.bot_hints {
        match hint {
            BotHint::Nudge { id, team, points } => nudges.push((id, *team, points)),
            BotHint::Camp { id, team, p } => camps.push((id, *team, *p)),
            BotHint::Sprint { id, team, polygon } => sprints.push((id, *team, polygon)),
            BotHint::Spawn { id, team, a, b } => spawns.push((id, *team, *a, *b)),
            BotHint::Stuck {
                id,
                team,
                center,
                radius,
                yaw,
            } => stuck.push((id, *team, *center, *radius, *yaw)),
        }
    }

    w.u32(nudges.len() as u32);
    for (id, team, points) in nudges {
        w.string(id);
        w.u8(hint_team_byte(team));
        w.u32(points.len() as u32);
        for &pt in points {
            w.point(pt);
        }
    }
    w.u32(camps.len() as u32);
    for (id, team, pt) in camps {
        w.string(id);
        w.u8(hint_team_byte(team));
        w.point(pt);
    }
    w.u32(sprints.len() as u32);
    for (id, team, polygon) in sprints {
        w.string(id);
        w.u8(hint_team_byte(team));
        w.u32(polygon.len() as u32);
        for &pt in polygon {
            w.point(pt);
        }
    }
    w.u32(spawns.len() as u32);
    for (id, team, a, b) in spawns {
        w.string(id);
        w.u8(hint_team_byte(team));
        w.point(a);
        w.point(b);
    }
    w.u32(stuck.len() as u32);
    for (id, team, center, radius, yaw) in stuck {
        w.string(id);
        w.u8(hint_team_byte(team));
        w.point(center);
        w.f64(radius);
        w.f64(yaw);
    }

    if !map.windows.is_empty() || !map.doors.is_empty() || map.is_zombots() {
        w.u32(map.windows.len() as u32);
        for win in &map.windows {
            w.string(&win.id);
            w.string(&win.wall_id);
            w.point(win.center);
        }
        if !map.doors.is_empty() || map.is_zombots() {
            w.u32(map.doors.len() as u32);
            for door in &map.doors {
                w.string(&door.id);
                w.string(&door.wall_id);
                w.point(door.center);
                w.u16(door.cost.unwrap_or(500).min(u16::MAX as u32) as u16);
            }
        }
        if map.is_zombots() {
            w.u8(map.spawn_corner.unwrap_or(0));
        }
    }
    w.finish()
}

pub fn encode_synchronize_bots_request(request_id: u32, bots: &[BotDefinition]) -> Vec<u8> {
    let mut w = WireWriter::new(REQUEST_SYNCHRONIZE_BOTS, request_id);
    w.u32(bots.len() as u32);
    for bot in bots {
        w.string(&bot.id);
        w.u8(bot.role as u8);
        w.string(&bot.profile);
        w.u32(bot.random_seed);
        w.bool(bot.profile_data.is_some());
        if let Some(pd) = &bot.profile_data {
            w.string(pd);
        }
    }
    w.finish()
}

fn write_weapon(w: &mut WireWriter, weapon: &WeaponSnapshot) {
    w.u16(weapon.id);
    w.i32(weapon.ammo_in_magazine);
    w.i32(weapon.spare_clips);
    w.bool(weapon.reloading);
    w.f64(weapon.last_shot_tick);
}

fn write_inventory(w: &mut WireWriter, inv: &WeaponInventorySnapshot) {
    w.u16(inv.id);
    w.i32(inv.ammo_in_magazine);
    w.i32(inv.spare_clips);
}

fn write_skill(w: &mut WireWriter, s: &SkillSnapshot) {
    w.string(&s.id);
    w.bool(s.equipped);
    w.f64(s.charge);
    w.i32(s.active_until_tick.unwrap_or(NULL_I32));
    w.u8(match s.can_activate {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    });
}

fn write_player(w: &mut WireWriter, p: &PlayerSnapshot) {
    w.string(&p.id);
    w.u8(p.kind as u8);
    w.u8(p.team as u8);
    let mut flags = 0u8;
    if p.alive {
        flags |= 1;
    }
    if p.crouch {
        flags |= 2;
    }
    if p.on_ground {
        flags |= 4;
    }
    if p.sprint_stamina.is_some() {
        flags |= 8;
    }
    if !matches!(p.move_yaw, MoveYaw::Absent) {
        flags |= 16;
    }
    if p.match_player.is_some() {
        flags |= 32;
    }
    if p.unlimited_ammo.is_some() {
        flags |= 64;
    }
    if p.weapons.is_some() {
        flags |= 128;
    }
    w.u8(flags);

    let mut flags2 = 0u8;
    if p.glitch_state.is_some() {
        flags2 |= 1;
    }
    if matches!(p.move_yaw, MoveYaw::Null) {
        flags2 |= 2;
    }
    if p.match_player == Some(true) {
        flags2 |= 4;
    }
    if p.unlimited_ammo == Some(true) {
        flags2 |= 8;
    }
    if let Some(dir) = p.objective_directive {
        flags2 |= (dir as u8) << 4;
    }
    w.u8(flags2);

    w.f64(p.health);
    w.i32(p.score);
    w.u32(p.spawned_at_tick);
    w.f64(p.x);
    w.f64(p.y);
    w.f64(p.z);
    w.f64(p.velocity_x);
    w.f64(p.velocity_y);
    w.f64(p.velocity_z);
    w.f64(p.yaw);
    w.f64(p.pitch);

    if let Some(st) = p.sprint_stamina {
        w.f64(st);
    }
    if let MoveYaw::Value(my) = p.move_yaw {
        w.f64(my);
    }
    if let Some(weapons) = &p.weapons {
        w.u16(weapons.len() as u16);
        for inv in weapons {
            write_inventory(w, inv);
        }
    }
    if let Some(gs) = p.glitch_state {
        w.u8(match gs {
            GlitchVisibility::Hidden => 0,
            GlitchVisibility::Revealed => 1,
            GlitchVisibility::None => 2,
        });
    }
    write_weapon(w, &p.weapon);
    w.u16(p.skills.len() as u16);
    for sk in &p.skills {
        write_skill(w, sk);
    }
}

fn write_frame(w: &mut WireWriter, frame: &ThinkFrame) {
    w.u32(frame.tick);
    w.f64(frame.sim_delta);
    w.string(&frame.map_revision);
    let has_combat_delay = frame.combat_delay_ms_a.is_some() || frame.combat_delay_ms_b.is_some();
    let has_door_push = frame.door_push_a.is_some() || frame.door_push_b.is_some();
    let mut door_byte = u8::from(frame.doors_open);
    if frame.open_sliding_door_ids.is_some() {
        door_byte |= FRAME_OPEN_SLIDING_DOORS;
    }
    if frame.zombie_lure.is_some() {
        door_byte |= FRAME_ZOMBIE_LURE;
    }
    if has_combat_delay {
        door_byte |= FRAME_COMBAT_DELAY;
    }
    if has_door_push {
        door_byte |= FRAME_DOOR_PUSH;
    }
    w.u8(door_byte);
    w.i32(frame.door_change_tick.unwrap_or(NULL_I32));
    w.i32(frame.team_score_a);
    w.i32(frame.team_score_b);
    w.u32(frame.players.len() as u32);
    for p in &frame.players {
        write_player(w, p);
    }
    w.bool(frame.match_over);
    if let Some(open_ids) = &frame.open_sliding_door_ids {
        w.u16(open_ids.len().min(u16::MAX as usize) as u16);
        for id in open_ids {
            w.string(id);
        }
    }
    if let Some(lure) = frame.zombie_lure {
        w.point(lure);
    }
    if has_combat_delay {
        w.f64(frame.combat_delay_ms_a.unwrap_or(0.0));
        w.f64(frame.combat_delay_ms_b.unwrap_or(0.0));
    }
    if has_door_push {
        w.f64(frame.door_push_a.unwrap_or(0.0));
        w.f64(frame.door_push_b.unwrap_or(0.0));
    }
}

pub fn encode_think_batch_request(request_id: u32, input: &ThinkBatchInput) -> Vec<u8> {
    let mut w = WireWriter::new(REQUEST_THINK_BATCH, request_id);
    write_frame(&mut w, &input.frame);
    w.u32(input.apply_tick);
    w.u32(input.bots.len() as u32);
    for bot in &input.bots {
        w.string(&bot.bot_id);
        w.u32(bot.spawned_at_tick);
    }
    w.finish()
}

pub fn encode_shutdown_request(request_id: u32) -> Vec<u8> {
    WireWriter::new(REQUEST_SHUTDOWN, request_id).finish()
}

fn read_action(r: &mut WireReader<'_>) -> Option<ReadyAction> {
    let flags = r.u8();
    if (flags & 1) == 0 {
        return None;
    }
    let (input, melee, look_samples) = if (flags & 2) != 0 {
        let keys = r.u8();
        let yaw = r.f64();
        let pitch = r.f64();
        let inp = BotInputIntent {
            forward: (keys & 1) != 0,
            backward: (keys & 2) != 0,
            left: (keys & 4) != 0,
            right: (keys & 8) != 0,
            jump: (keys & 16) != 0,
            sprint: (keys & 32) != 0,
            crouch: (keys & 64) != 0,
            yaw,
            pitch,
        };
        let melee = (keys & 128) != 0;
        let sample_count = usize::from(r.u8());
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            samples.push(BotLookSample {
                yaw: r.f64(),
                pitch: r.f64(),
            });
        }
        (Some(inp), melee, samples)
    } else {
        (None, false, Vec::new())
    };
    let weapon = if (flags & 64) != 0 {
        Some(r.u16())
    } else {
        None
    };
    let ability = if (flags & 128) != 0 {
        Some(r.string())
    } else {
        None
    };
    let shoot = if (flags & 4) != 0 {
        Some((flags & 8) != 0)
    } else {
        None
    };
    let reload = if (flags & 16) != 0 {
        Some((flags & 32) != 0)
    } else {
        None
    };
    Some(ReadyAction {
        input,
        look_samples,
        shoot,
        melee,
        reload,
        weapon,
        ability,
    })
}

/// Decode a response payload (the bytes *after* the 4-byte little-endian length prefix).
pub fn decode_response_payload(payload: &[u8]) -> Option<PipelineResponse> {
    if payload.len() < 8 || payload.len() > BOT_THINK_MAX_FRAME_BYTES {
        return None;
    }
    if payload[0] != MAGIC[0] || payload[1] != MAGIC[1] || payload[2] != BOT_THINK_WIRE_VERSION {
        return None;
    }
    let kind = payload[3];
    let request_id = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let mut r = WireReader::new(&payload[8..]);

    let resp = match kind {
        RESPONSE_HELLO => PipelineResponse::Hello {
            request_id,
            protocol_version: r.u16(),
            engine_version: r.string(),
        },
        RESPONSE_ACKNOWLEDGEMENT => PipelineResponse::Acknowledgement {
            request_id,
            accepted: r.bool(),
        },
        RESPONSE_THINK_BATCH => {
            let tick = r.u32();
            let apply_tick = r.u32();
            let map_revision = r.string();
            let count = r.u32() as usize;
            // Each decision consumes at least 2 (id len) + 4 (spawned_at_tick) + 1 (action flag) = 7 bytes.
            if !r.ok || count > r.remaining() / 7 {
                return None;
            }
            let mut decisions = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                if !r.ok {
                    return None;
                }
                let bot_id = r.string();
                let spawned_at_tick = r.u32();
                let action = read_action(&mut r);
                decisions.push(BotDecision {
                    bot_id,
                    spawned_at_tick,
                    action,
                });
            }
            PipelineResponse::ThinkBatch {
                request_id,
                output: ThinkBatchOutput {
                    tick,
                    apply_tick,
                    map_revision,
                    decisions,
                },
            }
        }
        RESPONSE_ERROR => PipelineResponse::Error {
            request_id,
            code: r.string(),
            message: r.string(),
            recoverable: r.bool(),
        },
        _ => return None,
    };

    (r.ok && r.remaining() == 0).then_some(resp)
}

// ---------------------------------------------------------------------------
// Brain side: decode requests, encode responses. Mirrors the TS
// `decodeBotThinkPipelineRequestFrame` / `encodeBotThinkPipelineResponseFrame`
// so an in-process Rust brain can be fed recorded TS traces byte for byte and
// can serve Protocol v5 as a subprocess.
// ---------------------------------------------------------------------------

/// Sliding door cost the TS `runtimeMap` treats as the default (`SLIDING_DOOR_COST`).
pub const DEFAULT_SLIDING_DOOR_COST: u32 = 500;

#[derive(Debug, Clone, PartialEq)]
pub enum PipelineRequest {
    Hello {
        request_id: u32,
        protocol_version: u16,
        client_name: String,
    },
    LoadMap {
        request_id: u32,
        revision: String,
        map: Box<DoorsMap>,
    },
    SynchronizeBots {
        request_id: u32,
        bots: Vec<BotDefinition>,
    },
    ThinkBatch {
        request_id: u32,
        input: ThinkBatchInput,
    },
    Shutdown {
        request_id: u32,
    },
}

impl PipelineRequest {
    pub fn request_id(&self) -> u32 {
        match self {
            Self::Hello { request_id, .. }
            | Self::LoadMap { request_id, .. }
            | Self::SynchronizeBots { request_id, .. }
            | Self::ThinkBatch { request_id, .. }
            | Self::Shutdown { request_id } => *request_id,
        }
    }
}

fn edge_from_byte(b: u8) -> EdgeId {
    match b {
        1 => EdgeId::East,
        2 => EdgeId::North,
        3 => EdgeId::West,
        _ => EdgeId::South,
    }
}

fn hint_team_from_byte(b: u8) -> BotHintTeam {
    if b == 0 { BotHintTeam::A } else { BotHintTeam::B }
}

fn read_side(r: &mut WireReader<'_>) -> TeamSide {
    let edge = edge_from_byte(r.u8());
    TeamSide {
        corners: edge.corners(),
        edge,
        door_half_width: r.f64(),
        spawn_radius: r.f64(),
    }
}

/// Bounded element count: each element needs at least `min_bytes` more bytes.
fn read_count(r: &mut WireReader<'_>, min_bytes: usize) -> Option<usize> {
    let n = r.u32() as usize;
    (r.ok && n <= r.remaining() / min_bytes.max(1)).then_some(n)
}

/// Mirrors TS `readMap` + `runtimeMap` (bot engine `runtime/map.ts`).
/// Returns `(revision, map)`.
fn read_map(r: &mut WireReader<'_>) -> Option<(String, DoorsMap)> {
    let name = r.string();
    let revision = r.string();
    let format_version = r.u16();
    let bounds = MapBounds {
        min_x: r.f64(),
        max_x: r.f64(),
        min_z: r.f64(),
        max_z: r.f64(),
    };
    let team_a = read_side(r);
    let team_b = read_side(r);
    let wall_count = read_count(r, 2 + 32 + 1)?;
    let mut walls = Vec::with_capacity(wall_count);
    for _ in 0..wall_count {
        let id = r.string();
        let a = r.point();
        let b = r.point();
        let kind = match r.u8() {
            0 => WallKind::Full,
            1 => WallKind::Half,
            _ => WallKind::Float,
        };
        walls.push(Wall { id, a, b, kind });
    }
    let corner_count = read_count(r, 16)?;
    let mut wall_corners = Vec::with_capacity(corner_count);
    for _ in 0..corner_count {
        wall_corners.push(r.point());
    }
    let mut bot_hints = Vec::new();
    for _ in 0..read_count(r, 2 + 1 + 4)? {
        let id = r.string();
        let team = hint_team_from_byte(r.u8());
        let n = read_count(r, 16)?;
        let points = (0..n).map(|_| r.point()).collect();
        bot_hints.push(BotHint::Nudge { id, team, points });
    }
    for _ in 0..read_count(r, 2 + 1 + 16)? {
        let id = r.string();
        let team = hint_team_from_byte(r.u8());
        let p = r.point();
        bot_hints.push(BotHint::Camp { id, team, p });
    }
    for _ in 0..read_count(r, 2 + 1 + 4)? {
        let id = r.string();
        let team = hint_team_from_byte(r.u8());
        let n = read_count(r, 16)?;
        let polygon = (0..n).map(|_| r.point()).collect();
        bot_hints.push(BotHint::Sprint { id, team, polygon });
    }
    for _ in 0..read_count(r, 2 + 1 + 32)? {
        let id = r.string();
        let team = hint_team_from_byte(r.u8());
        let a = r.point();
        let b = r.point();
        bot_hints.push(BotHint::Spawn { id, team, a, b });
    }
    for _ in 0..read_count(r, 2 + 1 + 32)? {
        let id = r.string();
        let team = hint_team_from_byte(r.u8());
        let center = r.point();
        let radius = r.f64();
        let yaw = r.f64();
        bot_hints.push(BotHint::Stuck {
            id,
            team,
            center,
            radius,
            yaw,
        });
    }
    let mut windows = Vec::new();
    if r.remaining() > 0 {
        for _ in 0..read_count(r, 2 + 2 + 16)? {
            let id = r.string();
            let wall_id = r.string();
            let center = r.point();
            windows.push(Window {
                id,
                wall_id,
                center,
            });
        }
    }
    let mut doors = Vec::new();
    if r.remaining() > 0 {
        for _ in 0..read_count(r, 2 + 2 + 16 + 2)? {
            let id = r.string();
            let wall_id = r.string();
            let center = r.point();
            let cost = u32::from(r.u16());
            doors.push(SlidingDoor {
                id,
                wall_id,
                center,
                cost: (cost != DEFAULT_SLIDING_DOOR_COST).then_some(cost),
            });
        }
    }
    let spawn_corner = if r.remaining() > 0 {
        let c = r.u8();
        Some(if c <= 3 { c } else { 0 })
    } else {
        None
    };
    let map = DoorsMap {
        version: if format_version == 1 { 1 } else { MAP_FORMAT_VERSION },
        name,
        description: None,
        bounds,
        grid_size: 1.0,
        mirror_mode: spawn_corner.map(|_| MapMirrorMode::Zombots),
        team_a,
        team_b,
        walls,
        windows,
        doors,
        spawn_corner,
        zombie_spawns: Vec::new(),
        gun_racks: Vec::new(),
        wall_corners,
        bot_hints,
    };
    Some((revision, map))
}

fn read_definition(r: &mut WireReader<'_>) -> Option<BotDefinition> {
    let id = r.string();
    let role = match r.u8() {
        0 => BotRole::Fill,
        1 => BotRole::Balance,
        2 => BotRole::Pool,
        3 => BotRole::Agent,
        4 => BotRole::Raid,
        _ => return None,
    };
    let profile = r.string();
    let random_seed = r.u32();
    let profile_data = if r.bool() { Some(r.string()) } else { None };
    Some(BotDefinition {
        id,
        role,
        profile,
        random_seed,
        profile_data,
    })
}

fn read_weapon(r: &mut WireReader<'_>) -> WeaponSnapshot {
    WeaponSnapshot {
        id: r.u16(),
        ammo_in_magazine: r.i32(),
        spare_clips: r.i32(),
        reloading: r.bool(),
        last_shot_tick: r.f64(),
    }
}

fn read_skill(r: &mut WireReader<'_>) -> SkillSnapshot {
    let id = r.string();
    let equipped = r.bool();
    let charge = r.f64();
    let active = r.i32();
    let can = r.u8();
    SkillSnapshot {
        id,
        equipped,
        charge,
        active_until_tick: (active != NULL_I32).then_some(active),
        can_activate: match can {
            0 => None,
            1 => Some(false),
            _ => Some(true),
        },
    }
}

fn read_player(r: &mut WireReader<'_>) -> Option<PlayerSnapshot> {
    let id = r.string();
    let kind = match r.u8() {
        0 => BodyKind::Human,
        1 => BodyKind::Bot,
        _ => BodyKind::Agent,
    };
    let team = if r.u8() == 0 { BotTeam::A } else { BotTeam::B };
    let flags = r.u8();
    let flags2 = r.u8();
    let health = r.f64();
    let score = r.i32();
    let spawned_at_tick = r.u32();
    let x = r.f64();
    let y = r.f64();
    let z = r.f64();
    let velocity_x = r.f64();
    let velocity_y = r.f64();
    let velocity_z = r.f64();
    let yaw = r.f64();
    let pitch = r.f64();
    let sprint_stamina = ((flags & 8) != 0).then(|| r.f64());
    let move_yaw = if (flags & 16) == 0 {
        MoveYaw::Absent
    } else if (flags2 & 2) != 0 {
        MoveYaw::Null
    } else {
        MoveYaw::Value(r.f64())
    };
    let weapons = if (flags & 128) != 0 {
        let n = usize::from(r.u16());
        if n > r.remaining() / 10 {
            return None;
        }
        Some(
            (0..n)
                .map(|_| WeaponInventorySnapshot {
                    id: r.u16(),
                    ammo_in_magazine: r.i32(),
                    spare_clips: r.i32(),
                })
                .collect(),
        )
    } else {
        None
    };
    let glitch_state = ((flags2 & 1) != 0).then(|| match r.u8() {
        0 => GlitchVisibility::Hidden,
        1 => GlitchVisibility::Revealed,
        _ => GlitchVisibility::None,
    });
    let weapon = read_weapon(r);
    let skill_count = usize::from(r.u16());
    if skill_count > r.remaining() / 16 {
        return None;
    }
    let skills = (0..skill_count).map(|_| read_skill(r)).collect();
    let objective_directive = match (flags2 >> 4) & 3 {
        1 => Some(ObjectiveDirective::Capture),
        2 => Some(ObjectiveDirective::Defend),
        3 => Some(ObjectiveDirective::Slay),
        _ => None,
    };
    Some(PlayerSnapshot {
        id,
        kind,
        team,
        alive: (flags & 1) != 0,
        crouch: (flags & 2) != 0,
        on_ground: (flags & 4) != 0,
        health,
        score,
        spawned_at_tick,
        x,
        y,
        z,
        velocity_x,
        velocity_y,
        velocity_z,
        yaw,
        pitch,
        sprint_stamina,
        move_yaw,
        match_player: ((flags & 32) != 0).then_some((flags2 & 4) != 0),
        unlimited_ammo: ((flags & 64) != 0).then_some((flags2 & 8) != 0),
        weapons,
        glitch_state,
        objective_directive,
        weapon,
        skills,
    })
}

fn read_frame(r: &mut WireReader<'_>) -> Option<ThinkFrame> {
    let tick = r.u32();
    let sim_delta = r.f64();
    let map_revision = r.string();
    let door_byte = r.u8();
    let door_change_tick = r.i32();
    let team_score_a = r.i32();
    let team_score_b = r.i32();
    let player_count = read_count(r, 100)?;
    let mut players = Vec::with_capacity(player_count);
    for _ in 0..player_count {
        players.push(read_player(r)?);
    }
    let match_over = r.bool();
    let open_sliding_door_ids = if (door_byte & FRAME_OPEN_SLIDING_DOORS) != 0 {
        let n = usize::from(r.u16());
        if n > r.remaining() / 2 {
            return None;
        }
        Some((0..n).map(|_| r.string()).collect())
    } else {
        None
    };
    let zombie_lure = ((door_byte & FRAME_ZOMBIE_LURE) != 0).then(|| r.point());
    let (combat_delay_ms_a, combat_delay_ms_b) = if (door_byte & FRAME_COMBAT_DELAY) != 0 {
        (Some(r.f64()), Some(r.f64()))
    } else {
        (None, None)
    };
    let (door_push_a, door_push_b) = if (door_byte & FRAME_DOOR_PUSH) != 0 {
        (Some(r.f64()), Some(r.f64()))
    } else {
        (None, None)
    };
    Some(ThinkFrame {
        tick,
        sim_delta,
        map_revision,
        doors_open: (door_byte & 1) != 0,
        door_change_tick: (door_change_tick != NULL_I32).then_some(door_change_tick),
        team_score_a,
        team_score_b,
        players,
        match_over,
        open_sliding_door_ids,
        zombie_lure,
        combat_delay_ms_a,
        combat_delay_ms_b,
        door_push_a,
        door_push_b,
    })
}

fn read_think_input(r: &mut WireReader<'_>) -> Option<ThinkBatchInput> {
    let frame = read_frame(r)?;
    let apply_tick = r.u32();
    let n = read_count(r, 6)?;
    let bots = (0..n)
        .map(|_| BotShardEntry {
            bot_id: r.string(),
            spawned_at_tick: r.u32(),
        })
        .collect();
    Some(ThinkBatchInput {
        frame,
        apply_tick,
        bots,
    })
}

/// Decode a request payload (the bytes *after* the 4-byte little-endian length prefix).
pub fn decode_request_payload(payload: &[u8]) -> Option<PipelineRequest> {
    if payload.len() < 8 || payload.len() > BOT_THINK_MAX_FRAME_BYTES {
        return None;
    }
    if payload[0] != MAGIC[0] || payload[1] != MAGIC[1] || payload[2] != BOT_THINK_WIRE_VERSION {
        return None;
    }
    let kind = payload[3];
    let request_id = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let mut r = WireReader::new(&payload[8..]);
    let req = match kind {
        REQUEST_HELLO => PipelineRequest::Hello {
            request_id,
            protocol_version: r.u16(),
            client_name: r.string(),
        },
        REQUEST_LOAD_MAP => {
            let (revision, map) = read_map(&mut r)?;
            PipelineRequest::LoadMap {
                request_id,
                revision,
                map: Box::new(map),
            }
        }
        REQUEST_SYNCHRONIZE_BOTS => {
            let n = read_count(&mut r, 2 + 1 + 2 + 4 + 1)?;
            let mut bots = Vec::with_capacity(n);
            for _ in 0..n {
                bots.push(read_definition(&mut r)?);
            }
            PipelineRequest::SynchronizeBots { request_id, bots }
        }
        REQUEST_THINK_BATCH => PipelineRequest::ThinkBatch {
            request_id,
            input: read_think_input(&mut r)?,
        },
        REQUEST_SHUTDOWN => PipelineRequest::Shutdown { request_id },
        _ => return None,
    };
    (r.ok && r.remaining() == 0).then_some(req)
}

fn write_action(w: &mut WireWriter, action: Option<&ReadyAction>) {
    let Some(action) = action else {
        w.u8(0);
        return;
    };
    let mut flags = 1u8;
    if action.input.is_some() {
        flags |= 2;
    }
    if let Some(shoot) = action.shoot {
        flags |= 4;
        if shoot {
            flags |= 8;
        }
    }
    if let Some(reload) = action.reload {
        flags |= 16;
        if reload {
            flags |= 32;
        }
    }
    if action.weapon.is_some() {
        flags |= 64;
    }
    if action.ability.is_some() {
        flags |= 128;
    }
    w.u8(flags);
    if let Some(input) = &action.input {
        let mut keys = 0u8;
        for (on, bit) in [
            (input.forward, 1),
            (input.backward, 2),
            (input.left, 4),
            (input.right, 8),
            (input.jump, 16),
            (input.sprint, 32),
            (input.crouch, 64),
            (action.melee, 128),
        ] {
            if on {
                keys |= bit;
            }
        }
        w.u8(keys);
        w.f64(input.yaw);
        w.f64(input.pitch);
        let n = action.look_samples.len().min(u8::MAX as usize);
        w.u8(n as u8);
        for s in &action.look_samples[..n] {
            w.f64(s.yaw);
            w.f64(s.pitch);
        }
    }
    if let Some(weapon) = action.weapon {
        w.u16(weapon);
    }
    if let Some(ability) = &action.ability {
        w.string(ability);
    }
}

pub fn encode_hello_response(request_id: u32, engine_version: &str) -> Vec<u8> {
    let mut w = WireWriter::new(RESPONSE_HELLO, request_id);
    w.u16(BOT_THINK_PROTOCOL_VERSION);
    w.string(engine_version);
    w.finish()
}

pub fn encode_acknowledgement_response(request_id: u32, accepted: bool) -> Vec<u8> {
    let mut w = WireWriter::new(RESPONSE_ACKNOWLEDGEMENT, request_id);
    w.bool(accepted);
    w.finish()
}

pub fn encode_think_batch_response(request_id: u32, output: &ThinkBatchOutput) -> Vec<u8> {
    let mut w = WireWriter::new(RESPONSE_THINK_BATCH, request_id);
    w.u32(output.tick);
    w.u32(output.apply_tick);
    w.string(&output.map_revision);
    w.u32(output.decisions.len() as u32);
    for d in &output.decisions {
        w.string(&d.bot_id);
        w.u32(d.spawned_at_tick);
        write_action(&mut w, d.action.as_ref());
    }
    w.finish()
}

pub fn encode_error_response(
    request_id: u32,
    code: &str,
    message: &str,
    recoverable: bool,
) -> Vec<u8> {
    let mut w = WireWriter::new(RESPONSE_ERROR, request_id);
    w.string(code);
    w.string(message);
    w.bool(recoverable);
    w.finish()
}
