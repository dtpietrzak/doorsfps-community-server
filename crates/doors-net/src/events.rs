//! Server->client event encoders and client->server control decoders matching
//! `server-community/shared/net/codec.ts` byte-for-byte.

use crate::bytes::{ByteReader, ByteWriter};
use crate::catalog::{index_to_skill, skill_to_index};
use crate::map_bin::write_map;
use crate::opcodes::NetOpcode;
use crate::packets::write_header;
use crate::snapshot::{
    MapVoteStatePayload, MatchPhase, PrematchPayload, RebalanceVoteStatePayload, WirePlayer,
    WireTeam, write_map_vote_state_body, write_player, write_prematch_body,
    write_rebalance_state_body,
};
use doors_world::DoorsMap;

// ── CombatBurst (24) ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireHitZone {
    Head,
    Body,
}

impl WireHitZone {
    #[inline]
    const fn to_u8(self) -> u8 {
        match self {
            Self::Head => 1,
            Self::Body => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireShotPellet {
    pub direction: [f32; 3],
    pub hit_id: Option<String>,
    pub hit_zone: Option<WireHitZone>,
    pub hit_point: Option<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireShot {
    pub shooter_id: String,
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub weapon: u8,
    pub hit_id: Option<String>,
    pub hit_zone: Option<WireHitZone>,
    pub hit_point: Option<[f32; 3]>,
    pub melee: bool,
    pub pellets: Vec<WireShotPellet>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireDamage {
    pub target_id: String,
    pub shooter_id: String,
    pub damage: u16,
    pub health: u8,
    pub zone: WireHitZone,
    pub alive: bool,
    pub critical: bool,
    pub hit_slow_stacks: Option<u8>,
    pub hit_slow_ends_at_tick: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireDeath {
    pub victim_id: String,
    pub killer_id: String,
    pub zone: WireHitZone,
    pub weapon: u8,
    pub killer_name: String,
    pub victim_name: String,
    pub killer_team: WireTeam,
    pub victim_team: WireTeam,
    pub killer_is_agent: bool,
    pub victim_is_agent: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WireCombatOutcome {
    pub shot: WireShot,
    pub damages: Vec<WireDamage>,
    pub deaths: Vec<WireDeath>,
    pub leech: bool,
}

fn write_vec3(w: &mut ByteWriter, v: [f32; 3]) {
    w.f32(v[0]);
    w.f32(v[1]);
    w.f32(v[2]);
}

fn write_shot_pellet(w: &mut ByteWriter, p: &WireShotPellet) {
    write_vec3(w, p.direction);
    let mut flags = 0u8;
    if p.hit_id.is_some() {
        flags |= 1;
    }
    if p.hit_zone.is_some() {
        flags |= 2;
    }
    if p.hit_point.is_some() {
        flags |= 4;
    }
    w.u8(flags);
    if let Some(id) = &p.hit_id {
        w.str8(id);
    }
    if let Some(zone) = p.hit_zone {
        w.u8(zone.to_u8());
    }
    if let Some(pt) = p.hit_point {
        write_vec3(w, pt);
    }
}

fn write_shot(w: &mut ByteWriter, s: &WireShot) {
    w.str8(&s.shooter_id);
    write_vec3(w, s.origin);
    write_vec3(w, s.direction);
    w.u8(s.weapon);
    let mut flags = 0u8;
    if s.hit_id.is_some() {
        flags |= 1;
    }
    if s.hit_zone.is_some() {
        flags |= 2;
    }
    if s.hit_point.is_some() {
        flags |= 4;
    }
    if s.melee {
        flags |= 8;
    }
    if !s.pellets.is_empty() {
        flags |= 16;
    }
    w.u8(flags);
    if let Some(id) = &s.hit_id {
        w.str8(id);
    }
    if let Some(zone) = s.hit_zone {
        w.u8(zone.to_u8());
    }
    if let Some(pt) = s.hit_point {
        write_vec3(w, pt);
    }
    if !s.pellets.is_empty() {
        let n = s.pellets.len().min(255);
        w.u8(n as u8);
        for pellet in &s.pellets[..n] {
            write_shot_pellet(w, pellet);
        }
    }
}

fn write_damage(w: &mut ByteWriter, d: &WireDamage) {
    w.str8(&d.target_id);
    w.str8(&d.shooter_id);
    w.u16(d.damage);
    w.u8(d.health);
    w.u8(d.zone.to_u8());
    let mut flags = 0u8;
    if d.alive {
        flags |= 1;
    }
    if d.critical {
        flags |= 2;
    }
    if d.hit_slow_stacks.is_some() {
        flags |= 4;
    }
    w.u8(flags);
    if let Some(stacks) = d.hit_slow_stacks {
        w.u8(stacks);
        w.u32(d.hit_slow_ends_at_tick.unwrap_or(0));
    }
}

fn write_death(w: &mut ByteWriter, d: &WireDeath) {
    w.str8(&d.victim_id);
    w.str8(&d.killer_id);
    w.u8(d.zone.to_u8());
    w.u8(d.weapon);
    w.str8(&d.killer_name);
    w.str8(&d.victim_name);
    let mut flags = 0u8;
    if d.killer_team == WireTeam::B {
        flags |= 1;
    }
    if d.victim_team == WireTeam::B {
        flags |= 2;
    }
    if d.killer_is_agent {
        flags |= 4;
    }
    if d.victim_is_agent {
        flags |= 8;
    }
    w.u8(flags);
}

pub fn encode_combat_burst(w: &mut ByteWriter, outcomes: &[WireCombatOutcome]) {
    write_header(w, NetOpcode::CombatBurst, 0);
    let n = outcomes.len().min(255);
    w.u8(n as u8);
    for oc in &outcomes[..n] {
        write_shot(w, &oc.shot);
        let mut of = 0u8;
        if !oc.damages.is_empty() {
            of |= 1;
        }
        if !oc.deaths.is_empty() {
            of |= 2;
        }
        if oc.leech {
            of |= 4;
        }
        w.u8(of);
        if !oc.damages.is_empty() {
            let dn = oc.damages.len().min(255);
            w.u8(dn as u8);
            for d in &oc.damages[..dn] {
                write_damage(w, d);
            }
        }
        if !oc.deaths.is_empty() {
            let dn = oc.deaths.len().min(255);
            w.u8(dn as u8);
            for d in &oc.deaths[..dn] {
                write_death(w, d);
            }
        }
    }
}

// ── Session & Roster Events ────────────────────────────────────────────────

pub fn encode_player_joined(w: &mut ByteWriter, player: &WirePlayer) {
    write_header(w, NetOpcode::PlayerJoined, 0);
    write_player(w, player);
}

pub fn encode_player_left(w: &mut ByteWriter, id: &str) {
    write_header(w, NetOpcode::PlayerLeft, 0);
    w.str8(id);
}

pub fn encode_player_connection_issue(w: &mut ByteWriter, id: &str, timeout_seconds: u8) {
    write_header(w, NetOpcode::PlayerConnectionIssue, 0);
    w.str8(id);
    w.u8(timeout_seconds);
}

pub fn encode_player_connection_restored(w: &mut ByteWriter, id: &str, player: &WirePlayer) {
    write_header(w, NetOpcode::PlayerConnectionRestored, 0);
    w.str8(id);
    write_player(w, player);
}

pub fn encode_session_replaced(w: &mut ByteWriter, reason: &str, message: &str) {
    write_header(w, NetOpcode::SessionReplaced, 0);
    w.str8(reason);
    w.str16(message);
}

pub fn encode_kicked(w: &mut ByteWriter, reason: &str, message: &str) {
    write_header(w, NetOpcode::Kicked, 0);
    w.str8(reason);
    w.str16(message);
}

pub fn encode_player_respawned(w: &mut ByteWriter, player: &WirePlayer) {
    write_header(w, NetOpcode::PlayerRespawned, 0);
    write_player(w, player);
}

// ── Score / MatchStart / MapChange ─────────────────────────────────────────

pub struct ScorePayload<'a> {
    pub scorer_id: &'a str,
    pub team: WireTeam,
    pub score_a: i32,
    pub score_b: i32,
    pub player: &'a WirePlayer,
    pub reset_players: &'a [WirePlayer],
}

pub fn encode_score(w: &mut ByteWriter, s: &ScorePayload<'_>) {
    let mut flags = 0u16;
    if s.team == WireTeam::B {
        flags |= 1;
    }
    if !s.reset_players.is_empty() {
        flags |= 2;
    }
    write_header(w, NetOpcode::Score, flags);
    w.str8(s.scorer_id);
    w.u16(s.score_a.clamp(0, 65535) as u16);
    w.u16(s.score_b.clamp(0, 65535) as u16);
    write_player(w, s.player);
    if !s.reset_players.is_empty() {
        let n = s.reset_players.len().min(255);
        w.u8(n as u8);
        for p in &s.reset_players[..n] {
            write_player(w, p);
        }
    }
}

pub struct MatchStartPayload<'a> {
    pub doors_open: bool,
    pub door_change_tick: u32,
    pub match_end_tick: u32,
    pub score_a: i32,
    pub score_b: i32,
    pub phase: Option<MatchPhase>,
    pub players: &'a [WirePlayer],
}

pub fn encode_match_start(w: &mut ByteWriter, m: &MatchStartPayload<'_>) {
    let mut flags = 0u16;
    if m.doors_open {
        flags |= 1;
    }
    if m.phase.is_some() {
        flags |= 2;
    }
    write_header(w, NetOpcode::MatchStart, flags);
    w.u32(m.door_change_tick);
    w.u32(m.match_end_tick);
    w.u16(m.score_a.clamp(0, 65535) as u16);
    w.u16(m.score_b.clamp(0, 65535) as u16);
    if let Some(phase) = m.phase {
        w.u8(phase as u8);
    }
    let n = m.players.len().min(255);
    w.u8(n as u8);
    for p in &m.players[..n] {
        write_player(w, p);
    }
}

/// `PrematchState` (37). Header flags stay 0; the body is `writePrematch`.
pub fn encode_prematch_state(w: &mut ByteWriter, p: &PrematchPayload) {
    write_header(w, NetOpcode::PrematchState, 0);
    write_prematch_body(w, p);
}

/// `MatchVoided` (38). `freeToLeave` is not a flag; decoders set it true.
pub fn encode_match_voided(
    w: &mut ByteWriter,
    abandoned_by_id: &str,
    abandoned_by_name: &str,
    message: &str,
) {
    write_header(w, NetOpcode::MatchVoided, 0);
    w.str8(abandoned_by_id);
    w.str8(abandoned_by_name);
    w.str16(message);
}

/// One skill on a spectated player's bar. `state` is a `SPEC_SKILL_*` value.
pub struct SpectatorSkill<'a> {
    pub id: &'a str,
    pub state: u8,
}

pub const SPEC_SKILL_READY: u8 = 0;
pub const SPEC_SKILL_ACTIVE: u8 = 1;
pub const SPEC_SKILL_SPENT: u8 = 2;
pub const SPEC_SKILL_DIMMED: u8 = 3;
pub const SPEC_SKILL_LOCKED: u8 = 4;

pub struct SpectatorSkillsRow<'a> {
    pub player_id: &'a str,
    /// Bar order. `None` is an empty slot.
    pub slots: Vec<Option<SpectatorSkill<'a>>>,
    /// Skill fired since the previous packet.
    pub used: Option<&'a str>,
}

/// `SpectatorSkills` (48).
pub fn encode_spectator_skills(w: &mut ByteWriter, rows: &[SpectatorSkillsRow<'_>]) {
    write_header(w, NetOpcode::SpectatorSkills, 0);
    let n = rows.len().min(255);
    w.u8(n as u8);
    for row in &rows[..n] {
        w.str8(row.player_id);
        let slots = row.slots.len().min(255);
        w.u8(slots as u8);
        for slot in &row.slots[..slots] {
            w.u8(skill_to_index(slot.as_ref().map(|s| s.id)));
            w.u8(slot.as_ref().map_or(SPEC_SKILL_LOCKED, |s| s.state));
        }
        w.u8(skill_to_index(row.used));
    }
}

pub struct MapChangePayload<'a> {
    pub doors_open: bool,
    pub door_change_tick: u32,
    pub match_end_tick: u32,
    pub score_a: i32,
    pub score_b: i32,
    pub map: &'a DoorsMap,
    pub players: &'a [WirePlayer],
    pub ended_as_draw: bool,
    pub previous_scores: Option<(i32, i32)>,
    pub raid_stage: bool,
    pub prev_map: Option<&'a str>,
    pub next_map: Option<&'a str>,
}

pub fn encode_map_change(w: &mut ByteWriter, m: &MapChangePayload<'_>) {
    let mut flags = 0u16;
    if m.doors_open {
        flags |= 1;
    }
    if m.ended_as_draw {
        flags |= 2;
    }
    if m.previous_scores.is_some() {
        flags |= 4;
    }
    if m.raid_stage {
        flags |= 8;
    }
    let prev_map = m.prev_map.map(str::trim).filter(|s| !s.is_empty());
    let next_map = m.next_map.map(str::trim).filter(|s| !s.is_empty());
    if prev_map.is_some() {
        flags |= 16;
    }
    if next_map.is_some() {
        flags |= 32;
    }
    write_header(w, NetOpcode::MapChange, flags);
    w.u32(m.door_change_tick);
    w.u32(m.match_end_tick);
    w.u16(m.score_a.clamp(0, 65535) as u16);
    w.u16(m.score_b.clamp(0, 65535) as u16);
    write_map(w, m.map);
    let n = m.players.len().min(255);
    w.u8(n as u8);
    for p in &m.players[..n] {
        write_player(w, p);
    }
    if let Some((pa, pb)) = m.previous_scores {
        w.u16(pa.clamp(0, 65535) as u16);
        w.u16(pb.clamp(0, 65535) as u16);
    }
    if let Some(pm) = prev_map {
        w.str8(pm);
    }
    if let Some(nm) = next_map {
        w.str8(nm);
    }
}

// ── Ping (40) / Pong (9) ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PingSrvTelemetry {
    pub hz: u8,
    pub avg: f32,
    pub peak: f32,
    pub budget_ms: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PingNetTelemetry {
    pub v_sent: u32,
    pub v_drop: u32,
    pub hb: u32,
    pub peak_wb: u32,
    pub h_sent: u32,
    pub h_drop: u32,
    pub h_peak_wb: u32,
    pub h_drop_clients: u32,
    pub rw_clamp: Option<(u32, u32, u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PingPayload {
    pub t: f64,
    pub srv: Option<PingSrvTelemetry>,
    pub net: Option<PingNetTelemetry>,
}

pub fn encode_ping(w: &mut ByteWriter, p: &PingPayload) {
    let mut flags = 0u16;
    if p.srv.is_some() {
        flags |= 1;
    }
    if p.net.is_some() {
        flags |= 2;
    }
    let has_rw = p.net.and_then(|n| n.rw_clamp).is_some();
    if has_rw {
        flags |= 4;
    }
    write_header(w, NetOpcode::Ping, flags);
    w.f64(p.t);
    if let Some(srv) = p.srv {
        w.u8(srv.hz);
        w.f32(srv.avg);
        w.f32(srv.peak);
        w.f32(srv.budget_ms);
    }
    if let Some(net) = p.net {
        w.u32(net.v_sent);
        w.u32(net.v_drop);
        w.u32(net.hb);
        w.u32(net.peak_wb);
        w.u32(net.h_sent);
        w.u32(net.h_drop);
        w.u32(net.h_peak_wb);
        w.u32(net.h_drop_clients);
    }
    if let Some((rw_clamp, rw_fwd, rw_back, h_rw_clamp)) = p.net.and_then(|n| n.rw_clamp) {
        w.u32(rw_clamp);
        w.u32(rw_fwd);
        w.u32(rw_back);
        w.u32(h_rw_clamp);
    }
}

pub fn decode_pong(r: &mut ByteReader<'_>, flags: u16) -> Option<f64> {
    let t = r.f64();
    if (flags & 1) != 0 {
        let _ = r.u8();
        let _ = r.f32();
        let _ = r.f32();
        let _ = r.f32();
    }
    if (flags & 2) != 0 {
        for _ in 0..8 {
            let _ = r.u32();
        }
    }
    if (flags & 4) != 0 {
        for _ in 0..4 {
            let _ = r.u32();
        }
    }
    r.is_ok().then_some(t)
}

// ── Team / Vote / Admin Events ─────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamChangeReason {
    None,
    Manual,
    AutoRebalance,
}

pub fn encode_team_changed(
    w: &mut ByteWriter,
    id: &str,
    team: WireTeam,
    reason: TeamChangeReason,
    player: &WirePlayer,
) {
    let mut flags = 0u16;
    if team == WireTeam::B {
        flags |= 1;
    }
    match reason {
        TeamChangeReason::Manual => flags |= 2,
        TeamChangeReason::AutoRebalance => flags |= 4,
        TeamChangeReason::None => {}
    }
    write_header(w, NetOpcode::TeamChanged, flags);
    w.str8(id);
    write_player(w, player);
}

pub fn encode_change_team_result(
    w: &mut ByteWriter,
    ok: bool,
    team: Option<WireTeam>,
    error: Option<&str>,
) {
    let mut flags = 0u16;
    if ok {
        flags |= 1;
    }
    match team {
        Some(WireTeam::A) => flags |= 2,
        Some(WireTeam::B) => flags |= 4,
        None => {}
    }
    if error.is_some() {
        flags |= 8;
    }
    write_header(w, NetOpcode::ChangeTeamResult, flags);
    if let Some(err) = error {
        w.str8(err);
    }
}

pub fn encode_auto_team_rebalance_notice(
    w: &mut ByteWriter,
    delay_ms: u32,
    from: WireTeam,
    to: WireTeam,
    message: &str,
) {
    write_header(
        w,
        NetOpcode::AutoTeamRebalanceNotice,
        u16::from(to == WireTeam::B),
    );
    w.u32(delay_ms);
    w.u8(u8::from(from == WireTeam::B));
    w.str16(message);
}

pub fn encode_auto_team_rebalance_cancel(w: &mut ByteWriter, reason: Option<&str>) {
    write_header(
        w,
        NetOpcode::AutoTeamRebalanceCancel,
        u16::from(reason.is_some()),
    );
    if let Some(r) = reason {
        w.str8(r);
    }
}

pub fn encode_team_rebalance_vote_result(
    w: &mut ByteWriter,
    ok: bool,
    voted: bool,
    error: Option<&str>,
) {
    let mut flags = 0u16;
    if ok {
        flags |= 1;
    }
    if voted {
        flags |= 2;
    }
    if error.is_some() {
        flags |= 4;
    }
    write_header(w, NetOpcode::TeamRebalanceVoteResult, flags);
    if let Some(err) = error {
        w.str8(err);
    }
}

pub fn encode_team_rebalance_vote_state(w: &mut ByteWriter, state: &RebalanceVoteStatePayload) {
    write_header(w, NetOpcode::TeamRebalanceVoteState, 0);
    write_rebalance_state_body(w, state);
}

pub fn encode_map_vote_state(w: &mut ByteWriter, state: &MapVoteStatePayload) {
    write_header(w, NetOpcode::MapVoteState, 0);
    write_map_vote_state_body(w, state);
}

pub struct AdminCommandResultPayload<'a> {
    pub ok: bool,
    pub command: Option<&'a str>,
    pub message: Option<&'a str>,
    pub error: Option<&'a str>,
    pub code: Option<&'a str>,
    pub jti: Option<&'a str>,
    pub data_json: Option<&'a str>,
}

pub fn encode_admin_command_result(w: &mut ByteWriter, r: &AdminCommandResultPayload<'_>) {
    let mut flags = 0u16;
    if r.ok {
        flags |= 1;
    }
    if r.command.is_some() {
        flags |= 2;
    }
    if r.message.is_some() {
        flags |= 4;
    }
    if r.error.is_some() {
        flags |= 8;
    }
    if r.code.is_some() {
        flags |= 16;
    }
    if r.jti.is_some() {
        flags |= 32;
    }
    if r.data_json.is_some() {
        flags |= 64;
    }
    write_header(w, NetOpcode::AdminCommandResult, flags);
    if let Some(c) = r.command {
        w.str8(c);
    }
    if let Some(m) = r.message {
        w.str16(m);
    }
    if let Some(e) = r.error {
        w.str16(e);
    }
    if let Some(c) = r.code {
        w.str8(c);
    }
    if let Some(j) = r.jti {
        w.str8(j);
    }
    if let Some(d) = r.data_json {
        w.str16(d);
    }
}

// ── Client -> Server Control Decoders ──────────────────────────────────────

pub fn decode_ability(r: &mut ByteReader<'_>) -> Option<&'static str> {
    let idx = r.u8();
    if !r.is_ok() {
        return None;
    }
    index_to_skill(idx)
}

pub fn decode_skill_loadout(r: &mut ByteReader<'_>) -> Option<Vec<Option<&'static str>>> {
    let n = usize::from(r.u8());
    let mut slots = Vec::with_capacity(n);
    for _ in 0..n {
        slots.push(index_to_skill(r.u8()));
    }
    r.is_ok().then_some(slots)
}

pub fn decode_change_team(flags: u16) -> Option<WireTeam> {
    if (flags & 2) != 0 {
        Some(WireTeam::B)
    } else if (flags & 1) != 0 {
        Some(WireTeam::A)
    } else {
        None
    }
}

/// `MatchReady`: a non-zero flag means ready.
pub fn decode_match_ready(flags: u16) -> bool {
    flags != 0
}

pub fn decode_team_rebalance_vote(flags: u16) -> bool {
    flags != 0
}

pub fn decode_map_vote(r: &mut ByteReader<'_>) -> Option<String> {
    let name = r.str8();
    r.is_ok().then_some(name)
}

pub fn decode_admin_command(r: &mut ByteReader<'_>) -> Option<String> {
    let token = r.str16();
    r.is_ok().then_some(token)
}

// ── MatchProgression (39) ──────────────────────────────────────────────────

/// Post-match authority-confirmed progression payload (opcode 39).
#[derive(Debug, Clone, PartialEq)]
pub struct MatchProgressionPayload {
    pub match_id: Option<u32>,
    pub skill_before: f64,
    pub skill_delta: f64,
    pub skill_after: f64,
    pub mmr_before: f64,
    pub mmr_delta: f64,
    pub mmr_after: f64,
    pub xp_before: f64,
    pub xp_earned: f64,
    pub xp_after: f64,
    pub coins_before: f64,
    pub coins_earned: f64,
    pub coins_after: f64,
    pub team_skill_pot: f64,
    pub team_share: f64,
    pub door_bonus: f64,
    pub doors: f64,
    pub share_of_pot: f64,
    pub performance_rank: f64,
    pub team_size: f64,
}

pub fn encode_match_progression(w: &mut ByteWriter, p: &MatchProgressionPayload) {
    let flags = u16::from(p.match_id.is_some());
    write_header(w, NetOpcode::MatchProgression, flags);
    if let Some(id) = p.match_id {
        w.u32(id);
    }
    for n in [
        p.skill_before,
        p.skill_delta,
        p.skill_after,
        p.mmr_before,
        p.mmr_delta,
        p.mmr_after,
        p.xp_before,
        p.xp_earned,
        p.xp_after,
        p.coins_before,
        p.coins_earned,
        p.coins_after,
        p.team_skill_pot,
        p.team_share,
        p.door_bonus,
        p.doors,
        p.share_of_pot,
        p.performance_rank,
        p.team_size,
    ] {
        w.f64(n);
    }
}

/// Server → client: bot heatmap tracking state (admin HUD).
pub fn encode_bot_heatmap_tracking(w: &mut ByteWriter, engaged: bool) {
    write_header(w, NetOpcode::BotHeatmapTracking, u16::from(engaged));
}

#[cfg(test)]
mod spectator_skills_tests {
    use super::*;

    /// The same bytes as `codec_test.ts`.
    #[test]
    fn spectator_skill_bars_match_the_ts_codec() {
        let rows = [SpectatorSkillsRow {
            player_id: "p1",
            slots: vec![Some(SpectatorSkill { id: "quick", state: SPEC_SKILL_ACTIVE }), None],
            used: Some("quick"),
        }];
        let mut w = ByteWriter::with_capacity(32);
        encode_spectator_skills(&mut w, &rows);
        assert_eq!(w.as_slice(), [7, 48, 0, 0, 1, 2, b'p', b'1', 2, 0, 1, 255, 4, 0]);
    }
}
