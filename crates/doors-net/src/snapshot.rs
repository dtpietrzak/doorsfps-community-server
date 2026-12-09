//! Full `GAME_PROTO = 7` `WirePlayer`, `Snapshot`, and `Welcome` encoders matching
//! `server-community/shared/net/codec.ts` field-for-field and flag-for-flag.

use crate::bytes::{ByteWriter, clamp_int, js_round, to_centi_i16, to_milli_i16, to_milli_i32};
use crate::catalog::{product_to_index, rank_to_index, skill_to_index};
use crate::map_bin::write_map;
use crate::opcodes::NetOpcode;
use crate::packets::write_header;
use doors_world::DoorsMap;
use std::sync::Arc;

// ── Player flags (matching codec.ts lines 81-120) ──────────────────────────

const PF_ALIVE: u32 = 1 << 0;
const PF_TEAM_B: u32 = 1 << 1;
const PF_AGENT: u32 = 1 << 2;
const PF_INVULN: u32 = 1 << 3;
const PF_CROUCH: u32 = 1 << 4;
const PF_SLIDE: u32 = 1 << 5;
const PF_RELOAD: u32 = 1 << 6;
const PF_SWITCH: u32 = 1 << 7;
const PF_CONN: u32 = 1 << 8;
const PF_AFK: u32 = 1 << 9;
const PF_HIT_SLOW: u32 = 1 << 10;
const PF_SLIDE_VEC: u32 = 1 << 11;
const PF_VEL_XYZ: u32 = 1 << 12;
const PF_WEAPON: u32 = 1 << 13;
const PF_AMMO: u32 = 1 << 14;
const PF_STAMINA: u32 = 1 << 15;
const PF_ABILITIES: u32 = 1 << 16;
const PF_GLITCH: u32 = 1 << 17;
const PF_ABILITY_META: u32 = 1 << 18;
const PF_SEQ: u32 = 1 << 19;
const PF_HOLD: u32 = 1 << 20;
const PF_KEYS: u32 = 1 << 21;
const PF_BOT_DEC: u32 = 1 << 22;
const PF_PING: u32 = 1 << 23;
const PF_NAME: u32 = 1 << 24;
const PF_SCOREBOARD: u32 = 1 << 25;
const PF_COSMETICS: u32 = 1 << 26;
const PF_XP: u32 = 1 << 27;
const PF_RANK: u32 = 1 << 28;
const PF_FOUNDER: u32 = 1 << 29;
const PF_AFK_KICK: u32 = 1 << 30;
const PF_EXT: u32 = 1 << 31;

const PF2_OVERSHIELD: u16 = 1 << 0;
const PF2_BOUNTY: u16 = 1 << 1;

const WEAPON_BYTE_ID_MASK: u8 = 0x3f;
const WEAPON_BYTE_ZOMBOTS: u8 = 0x40;
const WEAPON_BYTE_PUMPING: u8 = 0x80;
const WEAPON_BYTE_NO_WEAPON: u8 = 0x3f;

const ZB_DOWNED: u8 = 0x01;
const ZB_ARMED: u8 = 0x02;
const ZB_ARMED_SHIFT: u8 = 2;
const ZB_ARMED_MASK: u8 = 0x1f;
const ZB_WINDOW_CRAWL: u8 = 0x80;
const CRAWL_VARIANT_SHIFT: u8 = 6;
const CRAWL_PROGRESS_MASK: u8 = 0x3f;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WireTeam {
    #[default]
    A,
    B,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireGlitchState {
    Hidden,
    Revealed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireAbilityEntry {
    pub id: String,
    pub ends_at_tick: u32,
    pub cooldown_ends_at_tick: Option<u32>,
    pub from_pos: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireCosmetics {
    pub head: Option<u8>,
    pub visor: Option<u8>,
    pub shoulder: Option<u8>,
    pub body: Option<u8>,
    pub leg: Option<u8>,
    pub hue: Option<f64>,
    pub gun_hue: Option<f64>,
    pub pistol: Option<u8>,
    pub rifle: Option<u8>,
    pub shotgun: Option<u8>,
    pub crosshair: Option<u8>,
    pub scope: Option<u8>,
    pub bullet_hue: Option<f64>,
    pub crosshair_color: Option<i32>,
    pub name_hue: Option<f64>,
}

impl WireCosmetics {
    pub fn is_any_set(&self) -> bool {
        self.head.is_some()
            || self.visor.is_some()
            || self.shoulder.is_some()
            || self.body.is_some()
            || self.leg.is_some()
            || self.hue.is_some()
            || self.gun_hue.is_some()
            || self.pistol.is_some()
            || self.rifle.is_some()
            || self.shotgun.is_some()
            || self.crosshair.is_some()
            || self.scope.is_some()
            || self.bullet_hue.is_some()
            || self.crosshair_color.is_some()
            || self.name_hue.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WirePlayer {
    pub id: String,
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub health: f64,
    pub scale: f64,
    pub alive: bool,
    pub team: WireTeam,
    pub is_agent: bool,
    pub invulnerable: bool,
    pub crouch: bool,
    pub slide: bool,
    pub hit_slow_stacks: Option<u8>,
    pub hit_slow_ends_at_tick: Option<u32>,
    pub overshield: Option<f64>,
    pub bounty: bool,
    pub slide_remaining: Option<f64>,
    pub slide_dir_x: Option<f64>,
    pub slide_dir_z: Option<f64>,
    pub velocity_x: Option<f64>,
    pub velocity_y: Option<f64>,
    pub velocity_z: Option<f64>,
    pub weapon: Option<u8>,
    pub ammo_in_mag: Option<u8>,
    pub spare_clips: Option<u8>,
    pub reloading: bool,
    pub pumping: bool,
    pub switching: bool,
    pub sprint_stamina: Option<f64>,
    pub crouch_held_ticks: Option<u8>,
    pub abilities: Vec<WireAbilityEntry>,
    pub ability_spent: Vec<String>,
    pub ability_lock_ends_at_tick: Option<u32>,
    pub ability_regen_ends_at_tick: Option<u32>,
    pub glitch: Option<WireGlitchState>,
    pub last_processed_input_seq: Option<u32>,
    pub input_hold_ticks: Option<u8>,
    pub keys: Option<u8>,
    pub bot_dec: Option<u32>,
    pub score: Option<i32>,
    pub kills: Option<i32>,
    pub deaths: Option<i32>,
    pub xp: Option<u32>,
    pub mms_rank_id: Option<String>,
    pub founder_badge: bool,
    pub connection_issue: bool,
    pub afk: bool,
    pub afk_kick_in: Option<u8>,
    pub ping: Option<u16>,
    pub cosmetics: WireCosmetics,
    pub downed: bool,
    pub armed_mask: Option<u8>,
    pub window_crawl_variant: Option<u8>,
    pub window_crawl_progress: Option<f64>,
}

/// Mirror of `writePlayer` in `server-community/shared/net/codec.ts`.
pub fn write_player(w: &mut ByteWriter, p: &WirePlayer) {
    let full = p.name.is_some();
    let mut flags = 0u32;
    if p.alive {
        flags |= PF_ALIVE;
    }
    if p.team == WireTeam::B {
        flags |= PF_TEAM_B;
    }
    if p.is_agent {
        flags |= PF_AGENT;
    }
    if p.invulnerable {
        flags |= PF_INVULN;
    }
    if p.crouch {
        flags |= PF_CROUCH;
    }
    if p.slide {
        flags |= PF_SLIDE;
    }
    if p.reloading {
        flags |= PF_RELOAD;
    }
    if p.switching {
        flags |= PF_SWITCH;
    }
    if p.connection_issue {
        flags |= PF_CONN;
    }
    if p.afk {
        flags |= PF_AFK;
    }
    if p.hit_slow_stacks.unwrap_or(0) > 0 {
        flags |= PF_HIT_SLOW;
    }
    if p.slide && p.slide_remaining.is_some() {
        flags |= PF_SLIDE_VEC;
    }
    if p.velocity_x.is_some() || p.velocity_y.is_some() || p.velocity_z.is_some() {
        flags |= PF_VEL_XYZ;
    }

    let crawl_variant = p
        .window_crawl_variant
        .filter(|v| (1..=3).contains(v))
        .unwrap_or(0);
    let zombots_byte: u8 = (if p.downed { ZB_DOWNED } else { 0 })
        | match p.armed_mask {
            Some(mask) => ZB_ARMED | ((mask & ZB_ARMED_MASK) << ZB_ARMED_SHIFT),
            None => 0,
        }
        | (if crawl_variant != 0 {
            ZB_WINDOW_CRAWL
        } else {
            0
        });

    if p.weapon.is_some() || p.pumping || zombots_byte != 0 {
        flags |= PF_WEAPON;
    }
    if p.ammo_in_mag.is_some() || p.spare_clips.is_some() {
        flags |= PF_AMMO;
    }
    if p.sprint_stamina.is_some() {
        flags |= PF_STAMINA;
    }
    if !p.abilities.is_empty() {
        flags |= PF_ABILITIES;
    }
    if p.glitch.is_some() {
        flags |= PF_GLITCH;
    }
    if p.last_processed_input_seq.is_some() {
        flags |= PF_SEQ;
    }
    if p.input_hold_ticks.is_some() {
        flags |= PF_HOLD;
    }
    if p.keys.is_some() {
        flags |= PF_KEYS;
    }
    if p.bot_dec.is_some() {
        flags |= PF_BOT_DEC;
    }
    if p.ping.is_some() {
        flags |= PF_PING;
    }
    if full {
        flags |= PF_NAME;
    }
    if p.score.is_some() || p.kills.is_some() || p.deaths.is_some() {
        flags |= PF_SCOREBOARD;
    }
    if p.cosmetics.is_any_set() {
        flags |= PF_COSMETICS;
    }
    if p.xp.is_some() {
        flags |= PF_XP;
    }
    if p.mms_rank_id.is_some() {
        flags |= PF_RANK;
    }
    if p.founder_badge {
        flags |= PF_FOUNDER;
    }
    if p.afk_kick_in.is_some() {
        flags |= PF_AFK_KICK;
    }
    if !p.ability_spent.is_empty()
        || p.ability_lock_ends_at_tick.is_some()
        || p.ability_regen_ends_at_tick.is_some()
    {
        flags |= PF_ABILITY_META;
    }

    let mut flags2 = 0u16;
    if p.overshield.unwrap_or(0.0) > 0.0 {
        flags2 |= PF2_OVERSHIELD;
    }
    if p.bounty {
        flags2 |= PF2_BOUNTY;
    }
    if flags2 != 0 {
        flags |= PF_EXT;
    }

    w.u32(flags);
    w.str8(&p.id);
    if full {
        w.f32(p.x as f32);
        w.f32(p.y as f32);
        w.f32(p.z as f32);
        w.f32(p.yaw as f32);
        w.f32(p.pitch as f32);
    } else {
        w.i32(to_milli_i32(p.x));
        w.i32(to_milli_i32(p.y));
        w.i32(to_milli_i32(p.z));
        w.i16(to_milli_i16(p.yaw));
        w.i16(to_milli_i16(p.pitch));
    }
    w.u8(js_round(p.health).clamp(0.0, 255.0) as u8);
    w.u8(js_round(p.scale * 100.0).clamp(10.0, 255.0) as u8);

    if (flags & PF_HIT_SLOW) != 0 {
        w.u8(p.hit_slow_stacks.unwrap_or(0));
        w.u32(p.hit_slow_ends_at_tick.unwrap_or(0));
    }
    if (flags & PF_SLIDE_VEC) != 0 {
        w.i16(to_centi_i16(p.slide_remaining.unwrap_or(0.0)));
        w.i16(to_milli_i16(p.slide_dir_x.unwrap_or(0.0)));
        w.i16(to_milli_i16(p.slide_dir_z.unwrap_or(0.0)));
    }
    if (flags & PF_VEL_XYZ) != 0 {
        w.i16(to_centi_i16(p.velocity_x.unwrap_or(0.0)));
        w.i16(to_centi_i16(p.velocity_y.unwrap_or(0.0)));
        w.i16(to_centi_i16(p.velocity_z.unwrap_or(0.0)));
    }
    if (flags & PF_WEAPON) != 0 {
        let id = p
            .weapon
            .unwrap_or(if p.pumping { 0 } else { WEAPON_BYTE_NO_WEAPON });
        w.u8((id & WEAPON_BYTE_ID_MASK)
            | (if p.pumping { WEAPON_BYTE_PUMPING } else { 0 })
            | (if zombots_byte != 0 {
                WEAPON_BYTE_ZOMBOTS
            } else {
                0
            }));
        if zombots_byte != 0 {
            w.u8(zombots_byte);
            if crawl_variant != 0 {
                let prog = js_round(
                    p.window_crawl_progress.unwrap_or(0.0) * f64::from(CRAWL_PROGRESS_MASK),
                )
                .clamp(0.0, f64::from(CRAWL_PROGRESS_MASK)) as u8;
                w.u8((crawl_variant << CRAWL_VARIANT_SHIFT) | prog);
            }
        }
    }
    if (flags & PF_AMMO) != 0 {
        w.u8(p.ammo_in_mag.unwrap_or(0));
        w.u8(p.spare_clips.unwrap_or(0));
    }
    if (flags & PF_STAMINA) != 0 {
        w.i16(to_centi_i16(p.sprint_stamina.unwrap_or(0.0)));
        w.u8(p.crouch_held_ticks.unwrap_or(0));
    }
    if (flags & PF_ABILITIES) != 0 {
        let count = p.abilities.len().min(255);
        w.u8(count as u8);
        for a in &p.abilities[..count] {
            let mut af = 0u8;
            if a.from_pos.is_some() {
                af |= 1;
            }
            if a.cooldown_ends_at_tick.is_some() {
                af |= 2;
            }
            w.u8(af);
            w.u8(skill_to_index(Some(a.id.as_str())));
            w.u32(a.ends_at_tick);
            if (af & 2) != 0 {
                w.u32(a.cooldown_ends_at_tick.unwrap_or(0));
            }
            if let Some([fx, fy, fz]) = a.from_pos {
                w.f32(fx);
                w.f32(fy);
                w.f32(fz);
            }
        }
    }
    if (flags & PF_GLITCH) != 0 {
        w.u8(match p.glitch {
            Some(WireGlitchState::Revealed) => 1,
            _ => 0,
        });
    }
    if (flags & PF_SEQ) != 0 {
        w.u32(p.last_processed_input_seq.unwrap_or(0));
    }
    if (flags & PF_HOLD) != 0 {
        w.u8(p.input_hold_ticks.unwrap_or(0));
    }
    if (flags & PF_KEYS) != 0 {
        w.u8(p.keys.unwrap_or(0));
    }
    if (flags & PF_BOT_DEC) != 0 {
        w.u32(p.bot_dec.unwrap_or(0));
    }
    if (flags & PF_PING) != 0 {
        w.u16(p.ping.unwrap_or(0));
    }
    if (flags & PF_NAME) != 0 {
        w.str8(p.name.as_deref().unwrap_or(""));
    }
    if (flags & PF_SCOREBOARD) != 0 {
        w.i16(clamp_int(f64::from(p.score.unwrap_or(0)), -32768, 32767) as i16);
        w.i16(clamp_int(f64::from(p.kills.unwrap_or(0)), -32768, 32767) as i16);
        w.i16(clamp_int(f64::from(p.deaths.unwrap_or(0)), -32768, 32767) as i16);
    }
    if (flags & PF_COSMETICS) != 0 {
        let c = &p.cosmetics;
        w.u8(c.head.unwrap_or(0));
        w.u8(c.visor.unwrap_or(0));
        w.u8(c.shoulder.unwrap_or(0));
        w.u8(c.body.unwrap_or(0));
        w.u8(c.leg.unwrap_or(0));
        w.i16(to_milli_i16(c.hue.unwrap_or(0.0)));
        w.i16(to_milli_i16(c.gun_hue.unwrap_or(0.0)));
        w.u8(c.pistol.unwrap_or(0));
        w.u8(c.rifle.unwrap_or(0));
        w.u8(c.shotgun.unwrap_or(0));
        w.u8(c.crosshair.unwrap_or(0));
        w.u8(c.scope.unwrap_or(0));
        w.i16(to_milli_i16(c.bullet_hue.unwrap_or(0.0)));
        w.i32(c.crosshair_color.unwrap_or(-1));
        w.i16(to_milli_i16(c.name_hue.unwrap_or(0.0)));
    }
    if (flags & PF_XP) != 0 {
        w.u32(p.xp.unwrap_or(0));
    }
    if (flags & PF_RANK) != 0 {
        w.u8(rank_to_index(p.mms_rank_id.as_deref()));
    }
    if (flags & PF_AFK_KICK) != 0 {
        w.u8(p.afk_kick_in.unwrap_or(0));
    }
    if (flags & PF_ABILITY_META) != 0 {
        let count = p.ability_spent.len().min(255);
        w.u8(count as u8);
        for id in &p.ability_spent[..count] {
            w.u8(skill_to_index(Some(id.as_str())));
        }
        w.u32(p.ability_lock_ends_at_tick.unwrap_or(0));
        w.u32(p.ability_regen_ends_at_tick.unwrap_or(0));
    }
    if (flags & PF_EXT) != 0 {
        w.u16(flags2);
        if (flags2 & PF2_OVERSHIELD) != 0 {
            w.u16(clamp_int(p.overshield.unwrap_or(0.0), 0, 65535) as u16);
        }
    }
}

// ── Snapshot ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MatchPhase {
    Prematch = 0,
    Live = 1,
    Intermission = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotTransportKind {
    Volatile,
    Heartbeat,
    Catchup,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotTransport {
    pub emit_seq: u32,
    pub emit_at_ms: f64,
    pub kind: SnapshotTransportKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireProjectile {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Shared per-tick snapshot state with pre-encoded player+projectile body.
/// Each session stamps its own `SnapshotTransport` header without re-encoding players.
#[derive(Debug, Clone)]
pub struct SharedSnapshot {
    pub tick: u32,
    pub doors_open: bool,
    pub door_change_tick: u32,
    pub match_end_tick: u32,
    pub score_a: i32,
    pub score_b: i32,
    pub phase: Option<MatchPhase>,
    /// Pre-encoded `[u8 playerCount][players...][u8 projectileCount][projectiles...]`.
    pub body: Arc<Vec<u8>>,
}

pub fn encode_snapshot_body(
    w: &mut ByteWriter,
    players: &[WirePlayer],
    projectiles: &[WireProjectile],
) {
    let n = players.len().min(255);
    w.u8(n as u8);
    for p in &players[..n] {
        write_player(w, p);
    }
    let pn = projectiles.len().min(255);
    w.u8(pn as u8);
    for pr in &projectiles[..pn] {
        w.str8(&pr.id);
        w.f32(pr.x);
        w.f32(pr.y);
        w.f32(pr.z);
    }
}

pub fn encode_snapshot_with_transport(
    w: &mut ByteWriter,
    snap: &SharedSnapshot,
    transport: Option<SnapshotTransport>,
) {
    let mut flags = 0u16;
    if snap.doors_open {
        flags |= 1;
    }
    if snap.phase.is_some() {
        flags |= 2;
    }
    if let Some(t) = transport {
        flags |= 4;
        match t.kind {
            SnapshotTransportKind::Volatile => {}
            SnapshotTransportKind::Heartbeat => flags |= 8,
            SnapshotTransportKind::Catchup => flags |= 16,
        }
    }
    write_header(w, NetOpcode::Snapshot, flags);
    w.u32(snap.tick);
    w.u32(snap.door_change_tick);
    w.u32(snap.match_end_tick);
    w.u16(snap.score_a.clamp(0, 65535) as u16);
    w.u16(snap.score_b.clamp(0, 65535) as u16);
    if let Some(phase) = snap.phase {
        w.u8(phase as u8);
    }
    if let Some(t) = transport {
        w.u32(t.emit_seq);
        w.f64(t.emit_at_ms);
    }
    w.bytes(&snap.body);
}

// ── Welcome + Trailers ─────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct MapVoteOption {
    pub name: String,
    pub votes: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MapVoteStatePayload {
    pub options: Vec<MapVoteOption>,
    pub voter_count: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameOverPlayerStat {
    pub id: String,
    pub name: String,
    pub team: WireTeam,
    pub score: i32,
    pub kills: i32,
    pub deaths: i32,
    pub alive: bool,
    pub xp: u32,
    pub mms_rank_id: Option<String>,
    pub founder_badge: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameOverWinner {
    A,
    B,
    Draw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpMode {
    Ranked,
    Unranked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    Competitive,
    Raid,
    Zombots,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameOverPayload {
    pub winner: GameOverWinner,
    pub score_a: i32,
    pub score_b: i32,
    pub players: Vec<GameOverPlayerStat>,
    pub restart_in_seconds: u8,
    pub return_to_menu: bool,
    pub map_vote: Option<MapVoteStatePayload>,
    pub xp_mode: Option<XpMode>,
    pub match_kind: MatchKind,
    /// Welcome flag 1024 and GameOver flag 32. `None` leaves the flags off.
    pub raid: Option<RaidHudPayload>,
    /// GameOver flag 512. `None` leaves the flag off. Written after the raid HUD.
    pub zombots: Option<ZombotsHudPayload>,
}

/// `writeRaidHud` / `readRaidHud`. Door and goal are bytes. Blank map names
/// are omitted so the sub-flags stay clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidHudPayload {
    pub door: u8,
    pub goal: u8,
    pub respawn_ms: u32,
    pub title: String,
    pub map: Option<String>,
    pub prev_map: Option<String>,
    pub next_map: Option<String>,
}

pub fn write_raid_hud(w: &mut ByteWriter, raid: &RaidHudPayload) {
    w.u8(raid.door);
    w.u8(raid.goal);
    w.u32(raid.respawn_ms);
    w.str8(&raid.title);
    let map = trimmed_map(raid.map.as_deref());
    let prev = trimmed_map(raid.prev_map.as_deref());
    let next = trimmed_map(raid.next_map.as_deref());
    let mut sub = 0u8;
    if map.is_some() {
        sub |= 1;
    }
    if prev.is_some() {
        sub |= 2;
    }
    if next.is_some() {
        sub |= 4;
    }
    w.u8(sub);
    if let Some(name) = map {
        w.str8(name);
    }
    if let Some(name) = prev {
        w.str8(name);
    }
    if let Some(name) = next {
        w.str8(name);
    }
}

fn trimmed_map(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|name| !name.is_empty())
}

// ── zombots HUD (`writeZombotsHud` / `readZombotsHud`) ─────────────────────
// Enum tables are append-only. Discriminants are the wire indexes, which are
// not the doors-sim enum order (`start` is index 5 here and last in the sim).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ZombotsPhase {
    Waiting = 0,
    Intermission = 1,
    Wave = 2,
    Over = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ZombotsPointReason {
    Hit = 0,
    Kill = 1,
    WaveSurvived = 2,
    Door = 3,
    RevivePress = 4,
    Start = 5,
    PowerRecharge = 6,
    GunRack = 7,
    Distractor = 8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ZombotsRackWeapon {
    Pistol = 0,
    Rifle = 1,
    Shotgun = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ZombotsFeedEvent {
    WaveStart {
        wave: u16,
        zombie_count: u16,
    },
    WaveCleared {
        wave: u16,
    },
    PlayerDowned {
        player_id: String,
    },
    PlayerRevived {
        player_id: String,
        by: String,
        /// Fraction 0..=1. The wire stores `round(health * 100)` as a byte.
        health: f64,
    },
    PointsChanged {
        player_id: String,
        points: u32,
        delta: i32,
        reason: ZombotsPointReason,
    },
    DoorOpened {
        door_id: String,
        by: String,
    },
    WeaponTaken {
        player_id: String,
        rack_id: String,
        weapon: ZombotsRackWeapon,
    },
    RunOver {
        wave_reached: u16,
    },
    RackRefused {
        player_id: String,
        rack_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombotsHudPlayer {
    pub id: String,
    pub points: u32,
    /// Falls back to `points` on the wire when the caller leaves this equal.
    pub total_points: u32,
    pub headshots: u32,
    pub downed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombotsDoorPaid {
    pub door_id: String,
    pub paid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombotsHudRevive {
    pub reviver_id: String,
    pub target_id: String,
    pub presses: u8,
}

/// `writeZombotsHud`. Empty `events` writes a zero count, which the reader
/// omits. `distractor_uses == 0` and `distractor_ends_at_tick == 0` are
/// likewise omitted on read. A non-zero end tick always writes the rack id,
/// empty when `distractor_rack_id` is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct ZombotsHudPayload {
    pub phase: ZombotsPhase,
    pub wave: u16,
    pub zombies_left: u16,
    pub next_wave_at_tick: u32,
    pub open_door_ids: Vec<String>,
    pub door_paid: Vec<ZombotsDoorPaid>,
    pub players: Vec<ZombotsHudPlayer>,
    pub revives: Vec<ZombotsHudRevive>,
    pub events: Vec<ZombotsFeedEvent>,
    pub distractor_uses: u8,
    pub distractor_ends_at_tick: u32,
    pub distractor_rack_id: Option<String>,
}

fn write_zombots_feed_event(w: &mut ByteWriter, e: &ZombotsFeedEvent) {
    match e {
        ZombotsFeedEvent::WaveStart { wave, zombie_count } => {
            w.u8(0);
            w.u16(*wave);
            w.u16(*zombie_count);
        }
        ZombotsFeedEvent::WaveCleared { wave } => {
            w.u8(1);
            w.u16(*wave);
        }
        ZombotsFeedEvent::PlayerDowned { player_id } => {
            w.u8(2);
            w.str8(player_id);
        }
        ZombotsFeedEvent::PlayerRevived {
            player_id,
            by,
            health,
        } => {
            w.u8(3);
            w.str8(player_id);
            w.str8(by);
            let centi = clamp_int(js_round(health * 100.0), 0, 100);
            w.u8(centi as u8);
        }
        ZombotsFeedEvent::PointsChanged {
            player_id,
            points,
            delta,
            reason,
        } => {
            w.u8(4);
            w.str8(player_id);
            w.u32(*points);
            w.i32(*delta);
            w.u8(*reason as u8);
        }
        ZombotsFeedEvent::DoorOpened { door_id, by } => {
            w.u8(5);
            w.str8(door_id);
            w.str8(by);
        }
        ZombotsFeedEvent::WeaponTaken {
            player_id,
            rack_id,
            weapon,
        } => {
            w.u8(6);
            w.str8(player_id);
            w.str8(rack_id);
            w.u8(*weapon as u8);
        }
        ZombotsFeedEvent::RunOver { wave_reached } => {
            w.u8(7);
            w.u16(*wave_reached);
        }
        ZombotsFeedEvent::RackRefused { player_id, rack_id } => {
            w.u8(8);
            w.str8(player_id);
            w.str8(rack_id);
        }
    }
}

pub fn write_zombots_hud(w: &mut ByteWriter, o: &ZombotsHudPayload) {
    w.u8(o.phase as u8);
    w.u16(o.wave);
    w.u16(o.zombies_left);
    w.u32(o.next_wave_at_tick);
    let nd = o.open_door_ids.len().min(255);
    w.u8(nd as u8);
    for id in &o.open_door_ids[..nd] {
        w.str8(id);
    }
    let npd = o.door_paid.len().min(255);
    w.u8(npd as u8);
    for d in &o.door_paid[..npd] {
        w.str8(&d.door_id);
        w.u32(d.paid);
    }
    let np = o.players.len().min(255);
    w.u8(np as u8);
    for p in &o.players[..np] {
        w.str8(&p.id);
        w.u32(p.points);
        w.u8(u8::from(p.downed));
        w.u32(p.total_points);
        w.u32(p.headshots);
    }
    let nr = o.revives.len().min(255);
    w.u8(nr as u8);
    for rv in &o.revives[..nr] {
        w.str8(&rv.reviver_id);
        w.str8(&rv.target_id);
        w.u8(rv.presses);
    }
    let ne = o.events.len().min(255);
    w.u8(ne as u8);
    for e in &o.events[..ne] {
        write_zombots_feed_event(w, e);
    }
    w.u8(o.distractor_uses);
    w.u32(o.distractor_ends_at_tick);
    if o.distractor_ends_at_tick > 0 {
        w.str8(o.distractor_rack_id.as_deref().unwrap_or(""));
    }
}

/// Opcode 45, flags 0, then `writeZombotsHud`.
pub fn encode_zombots_state(w: &mut ByteWriter, hud: &ZombotsHudPayload) {
    write_header(w, NetOpcode::ZombotsState, 0);
    write_zombots_hud(w, hud);
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrematchPayload {
    pub phase: MatchPhase,
    pub human_count: u8,
    pub humans_ready: u8,
    pub min_humans: u8,
    pub can_vote: bool,
    pub ready_player_ids: Vec<String>,
    pub team_humans_a: u8,
    pub team_humans_b: u8,
    pub require_even_teams: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RebalanceVoteStatePayload {
    pub votes: u8,
    pub needed: u8,
    pub humans: u8,
    pub needed_by_balance: bool,
    pub you_voted: bool,
}

pub fn write_map_vote_state_body(w: &mut ByteWriter, s: &MapVoteStatePayload) {
    let n = s.options.len().min(255);
    w.u8(n as u8);
    for opt in &s.options[..n] {
        w.str8(&opt.name);
        w.u8(opt.votes);
    }
    w.u8(s.voter_count);
}

pub fn write_rebalance_state_body(w: &mut ByteWriter, s: &RebalanceVoteStatePayload) {
    w.u8(s.votes);
    w.u8(s.needed);
    w.u8(s.humans);
    w.u8(u8::from(s.needed_by_balance));
}

pub fn write_prematch_body(w: &mut ByteWriter, p: &PrematchPayload) {
    w.u8(p.phase as u8);
    w.u8(p.human_count);
    w.u8(p.humans_ready);
    w.u8(p.min_humans);
    w.u8(u8::from(p.can_vote));
    let n = p.ready_player_ids.len().min(255);
    w.u8(n as u8);
    for id in &p.ready_player_ids[..n] {
        w.str8(id);
    }
    w.u8(p.team_humans_a);
    w.u8(p.team_humans_b);
    w.u8(u8::from(p.require_even_teams));
}

pub fn encode_game_over_packet(w: &mut ByteWriter, g: &GameOverPayload) {
    let mut flags = 0u16;
    if g.return_to_menu {
        flags |= 1;
    }
    if g.map_vote.is_some() {
        flags |= 2;
    }
    match g.xp_mode {
        Some(XpMode::Ranked) => flags |= 4,
        Some(XpMode::Unranked) => flags |= 8,
        None => {}
    }
    match g.match_kind {
        MatchKind::Raid => flags |= 16,
        MatchKind::Zombots => flags |= 256,
        MatchKind::Competitive => {}
    }
    if g.raid.is_some() {
        flags |= 32;
    }
    if g.zombots.is_some() {
        flags |= 512;
    }
    match g.winner {
        GameOverWinner::A => flags |= 64,
        GameOverWinner::B => flags |= 128,
        GameOverWinner::Draw => {}
    }
    write_header(w, NetOpcode::GameOver, flags);
    w.u16(g.score_a.clamp(0, 65535) as u16);
    w.u16(g.score_b.clamp(0, 65535) as u16);
    let n = g.players.len().min(255);
    w.u8(n as u8);
    for p in &g.players[..n] {
        w.str8(&p.id);
        w.str8(&p.name);
        w.u8(u8::from(p.team == WireTeam::B));
        w.i16(clamp_int(f64::from(p.score), -32768, 32767) as i16);
        w.i16(clamp_int(f64::from(p.kills), -32768, 32767) as i16);
        w.i16(clamp_int(f64::from(p.deaths), -32768, 32767) as i16);
        w.u8(u8::from(p.alive));
        w.u32(p.xp);
        w.u8(rank_to_index(p.mms_rank_id.as_deref()));
        w.u8(u8::from(p.founder_badge));
    }
    w.u8(g.restart_in_seconds);
    if let Some(mv) = &g.map_vote {
        write_map_vote_state_body(w, mv);
    }
    if let Some(raid) = &g.raid {
        write_raid_hud(w, raid);
    }
    if let Some(zombots) = &g.zombots {
        write_zombots_hud(w, zombots);
    }
}

pub struct WelcomePayload<'a> {
    pub id: &'a str,
    pub server_name: &'a str,
    pub tick_rate: u8,
    pub snapshot_rate: u8,
    pub tick: u32,
    pub doors_open: bool,
    pub door_change_tick: u32,
    pub match_end_tick: u32,
    pub team: WireTeam,
    pub score_a: i32,
    pub score_b: i32,
    pub spawn: &'a WirePlayer,
    pub players: &'a [WirePlayer],
    pub map: &'a DoorsMap,
    pub ranked: bool,
    pub spectator: bool,
    pub autofill_bots: Option<u8>,
    pub match_kind: MatchKind,
    pub game_over: Option<&'a GameOverPayload>,
    pub prematch: Option<&'a PrematchPayload>,
    pub rebalance_vote: Option<&'a RebalanceVoteStatePayload>,
    pub owned_abilities: Option<&'a [String]>,
    pub skill_loadout: Option<&'a [Option<String>]>,
    pub raid: Option<&'a RaidHudPayload>,
    /// Welcome flag 4096. `None` leaves the flag off. Written after the raid HUD.
    pub zombots: Option<&'a ZombotsHudPayload>,
}

pub fn encode_welcome_packet(w: &mut ByteWriter, p: &WelcomePayload<'_>) {
    let mut flags = 0u16;
    if p.doors_open {
        flags |= 1;
    }
    if p.game_over.is_some() {
        flags |= 2;
    }
    if p.prematch.is_some() {
        flags |= 4;
    }
    if p.ranked {
        flags |= 8;
    }
    if p.autofill_bots.is_some() {
        flags |= 16;
    }
    if p.rebalance_vote.is_some() {
        flags |= 32;
    }
    if p.spectator {
        flags |= 64;
    }
    if p.owned_abilities.is_some() {
        flags |= 128;
    }
    if p.skill_loadout.is_some() {
        flags |= 256;
    }
    match p.match_kind {
        MatchKind::Raid => flags |= 512,
        MatchKind::Zombots => flags |= 2048,
        MatchKind::Competitive => {}
    }
    if p.raid.is_some() {
        flags |= 1024;
    }
    if p.zombots.is_some() {
        flags |= 4096;
    }

    write_header(w, NetOpcode::Welcome, flags);
    w.str8(p.id);
    w.str8(p.server_name);
    w.u8(p.tick_rate);
    w.u8(p.snapshot_rate);
    w.u32(p.tick);
    w.u32(p.door_change_tick);
    w.u32(p.match_end_tick);
    w.u8(u8::from(p.team == WireTeam::B));
    w.u16(p.score_a.clamp(0, 65535) as u16);
    w.u16(p.score_b.clamp(0, 65535) as u16);
    write_player(w, p.spawn);
    let n = p.players.len().min(255);
    w.u8(n as u8);
    for pl in &p.players[..n] {
        write_player(w, pl);
    }
    write_map(w, p.map);

    if let Some(go) = p.game_over {
        let mut inner = ByteWriter::with_capacity(256);
        encode_game_over_packet(&mut inner, go);
        // Skip proto + opcode (2 bytes), keep flags + body (matching codec.ts line 1626).
        w.bytes(&inner.as_slice()[2..]);
    }
    if let Some(pm) = p.prematch {
        write_prematch_body(w, pm);
    }
    if let Some(bots) = p.autofill_bots {
        w.u8(bots);
    }
    if let Some(rb) = p.rebalance_vote {
        write_rebalance_state_body(w, rb);
        w.u8(u8::from(rb.you_voted));
    }
    if let Some(owned) = p.owned_abilities {
        let count = owned.len().min(255);
        w.u8(count as u8);
        for id in &owned[..count] {
            w.u8(product_to_index(Some(id.as_str())));
        }
    }
    if let Some(slots) = p.skill_loadout {
        let count = slots.len().min(255);
        w.u8(count as u8);
        for id in &slots[..count] {
            w.u8(skill_to_index(id.as_deref()));
        }
    }
    if let Some(raid) = p.raid {
        write_raid_hud(w, raid);
    }
    if let Some(zombots) = p.zombots {
        write_zombots_hud(w, zombots);
    }
}
