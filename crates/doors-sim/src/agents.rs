//! Grey agents in arena matches, ported from TS `BotManager`
//! (`maybeSpawnAgentOnDoorClose`, `spawnAgent`, `allocAgentDoor`,
//! `pruneDeadAgents`, `clearAgents`), `PlayerManager` (`addAgent`, agent door
//! seal + post-agent power-up in `getDoorCycleState`,
//! `reopenDoorsAfterAgentsCleared`) and `bots/helpers/nav.ts`
//! (`agentDoorSpawn`).
//!
//! The door-close edge, count roll and first-door coin draw from the match
//! `agents` RNG stream, like TS epic 4.6.

use crate::constants::ms_to_ticks;
use crate::manager::{PREMATCH_DOORS_LOCKED_CLOSED, PlayerManager, RaidDoorPolicy, door_cycle_at};
use crate::player::{EntityRole, PlayerEquipment, Team};
use doors_math::{distance2, yaw_from_world_direction};
use doors_world::{DoorsMap, PLAYER_RADIUS, STAND_COLLISION_HEIGHT, TeamSide, door_segment};

/// At most this many grey agents alive at once (`MAX_AGENTS`).
pub const MAX_AGENTS: usize = 3;
/// `AGENT_SPAWN_COUNT_WEIGHTS` (1 / 2 / 3 agents per door close).
pub const AGENT_SPAWN_COUNT_WEIGHTS: [f64; 3] = [0.45, 0.35, 0.20];
/// `DOOR_POWER_UP_MS`: closed hold after the last agent dies.
pub const DOOR_POWER_UP_MS: u32 = 3_000;
pub const DOOR_POWER_UP_TICKS: u32 = ms_to_ticks(DOOR_POWER_UP_MS);
/// `DOOR_NAV_INSET` (`bots/helpers/nav.ts`).
const DOOR_NAV_INSET: f64 = 0.28;
/// `AGENT_DOOR_SPAWN_OUTSET`.
const AGENT_DOOR_SPAWN_OUTSET: f64 = 0.5;
/// `AGENT_ID_PREFIX`.
pub const AGENT_ID_PREFIX: &str = "agent:";
/// `EQUIPMENT_STYLE_DOME`.
const EQUIPMENT_STYLE_DOME: u8 = 4;

/// TS `rollAgentsPerDoorClose`.
pub fn roll_agents_per_door_close(r: f64) -> usize {
    if !r.is_finite() || r < 0.0 {
        return 1;
    }
    let [w1, w2, _] = AGENT_SPAWN_COUNT_WEIGHTS;
    if r < w1 {
        1
    } else if r < w1 + w2 {
        2
    } else {
        3
    }
}

/// TS `agentPlayerEquipment`: dome mesh set, neutral hues, Standard optic.
pub fn agent_player_equipment() -> PlayerEquipment {
    let d = EQUIPMENT_STYLE_DOME;
    PlayerEquipment {
        head: d,
        visor: d,
        shoulder: d,
        body: d,
        leg: d,
        pistol: d,
        rifle: d,
        shotgun: d,
        scope: 0,
        crosshair: d,
        ..PlayerEquipment::default()
    }
}

/// TS `agentDoorSpawn`: just inside a team's door (past the portal pad),
/// facing map center.
pub fn agent_door_spawn(map: &DoorsMap, door_team: Team) -> (f64, f64, f64) {
    let side: TeamSide = match door_team {
        Team::A => map.team_a,
        Team::B => map.team_b,
    };
    let [d0, d1] = door_segment(map.bounds, side);
    let (mid_x, mid_z) = ((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5);
    let b = map.bounds;
    let (cx, cz) = ((b.min_x + b.max_x) * 0.5, (b.min_z + b.max_z) * 0.5);
    let (dx, dz) = (cx - mid_x, cz - mid_z);
    // TS `distance2(dx, dz) || 1`.
    let d = distance2(dx, dz);
    let len = if d == 0.0 { 1.0 } else { d };
    let inset = DOOR_NAV_INSET + 0.55 + AGENT_DOOR_SPAWN_OUTSET;
    let x = mid_x + (dx / len) * inset;
    let z = mid_z + (dz / len) * inset;
    (x, z, yaw_from_world_direction(cx - x, cz - z))
}

impl PlayerManager {
    /// Grey agents on the roster (TS `agentCount`).
    pub fn agent_count(&self) -> usize {
        self.players
            .iter()
            .filter(|p| p.role == EntityRole::Agent)
            .count()
    }

    /// TS `getDoorCycleState`. Precedence: debug force, raid open, raid idle,
    /// prematch lock, agent seal, post-agent power-up, then the cycle.
    /// Pure: `step_tick` commits the power-up's new cycle origin. Raid open
    /// clears an elapsed hold without moving the origin.
    pub fn door_cycle_state(&self, tick: u32) -> (bool, u32) {
        let far = tick.saturating_add(self.match_duration_ticks);
        if self.debug_force_doors_open {
            return (true, far);
        }
        // Raid open stays open. Agents seal it. A power-up hold closes it
        // until the scheduled tick, then it opens again. No competitive cycle.
        if self.raid_door_policy == RaidDoorPolicy::Open {
            if self.agent_count() > 0 {
                return (false, far);
            }
            if let Some(until) = self.doors_power_up_until_tick
                && tick < until
            {
                return (false, until);
            }
            return (true, far);
        }
        if self.raid_door_policy == RaidDoorPolicy::Idle {
            return (false, far);
        }
        // Warm-up stays shut for the configured duration, not `match_end_tick`
        // (`u32::MAX` during prematch).
        if self.is_prematch() && PREMATCH_DOORS_LOCKED_CLOSED {
            return (false, far);
        }
        // Agents in the field: stay closed (no open countdown).
        if self.agent_count() > 0 {
            return (false, far);
        }
        if let Some(until) = self.doors_power_up_until_tick {
            if tick < until {
                return (false, until);
            }
            // Power-up finished: the open phase originates at the scheduled tick.
            return door_cycle_at(tick, until);
        }
        door_cycle_at(tick, self.door_cycle_origin_tick)
    }

    /// The side effect TS `getDoorCycleState` has once a power-up elapses.
    /// Idle ignores it. Open clears the hold and does not move the origin.
    /// Prematch returns before the cycle, so an elapsed power-up must not
    /// reopen the origin during warm-up.
    pub(crate) fn commit_door_power_up(&mut self, tick: u32) {
        if self.raid_door_policy == RaidDoorPolicy::Idle {
            return;
        }
        if self.raid_door_policy == RaidDoorPolicy::Open {
            if self.agent_count() == 0
                && let Some(until) = self.doors_power_up_until_tick
                && tick >= until
            {
                self.doors_power_up_until_tick = None;
            }
            return;
        }
        if self.is_prematch() {
            return;
        }
        if self.agent_count() == 0
            && let Some(until) = self.doors_power_up_until_tick
            && tick >= until
        {
            self.door_cycle_origin_tick = until;
            self.doors_power_up_until_tick = None;
        }
    }

    /// TS `maybeSpawnAgentOnDoorClose`, run at the start of a tick (TS
    /// `tickHousekeeping`, before bot apply / weapons). On an open -> closed
    /// door edge during a live match with humans present, drop 1–3 agents (map
    /// cap `MAX_AGENTS`). Returns the new agent ids.
    pub fn tick_agent_door_drops(&mut self, tick: u32, humans_present: bool) -> Vec<String> {
        let doors_open = self.door_cycle_state(tick).0;
        let prev = self.prev_doors_open.replace(doors_open);
        // A real open -> closed edge (never the first tick).
        if prev != Some(true) || doors_open {
            return Vec::new();
        }
        // Live competitive match only. Raid policy is `directedOnly` (the
        // runtime drops agents itself) and zombots has no grey agents. A
        // debug-force edge during warm-up must not drop agents.
        // `prev_doors_open` is already updated above.
        if self.match_over
            || self.is_prematch()
            || self.raid_door_policy != RaidDoorPolicy::Off
            || self.zombots_rules.is_some()
            || self.collision.map.is_zombots()
            || !humans_present
        {
            return Vec::new();
        }
        let have = self.agent_count();
        if have >= MAX_AGENTS {
            return Vec::new();
        }
        let want = roll_agents_per_door_close(self.rng.agents.next_f64());
        let n = want.min(MAX_AGENTS - have);
        let mut spawned = Vec::with_capacity(n);
        for _ in 0..n {
            match self.spawn_agent(tick) {
                Some(id) => spawned.push(id),
                None => break,
            }
        }
        spawned
    }

    /// Scripted raid drop at one door. Does not draw `alloc_agent_door`.
    pub fn spawn_agents_at_door(&mut self, count: u32, door_team: Team, tick: u32) -> Vec<String> {
        let have = self.agent_count();
        if have >= MAX_AGENTS {
            return Vec::new();
        }
        let n = (count as usize).min(MAX_AGENTS - have);
        let mut spawned = Vec::with_capacity(n);
        for _ in 0..n {
            match self.spawn_agent_at(Some(door_team), tick) {
                Some(id) => spawned.push(id),
                None => break,
            }
        }
        spawned
    }

    /// TS `spawnAgent` + `PlayerManager.addAgent`.
    fn spawn_agent(&mut self, tick: u32) -> Option<String> {
        self.spawn_agent_at(None, tick)
    }

    /// `forced_door` skips the coin flip. Competitive drops pass `None`.
    fn spawn_agent_at(&mut self, forced_door: Option<Team>, tick: u32) -> Option<String> {
        if self.agent_count() >= MAX_AGENTS {
            return None;
        }
        let door = forced_door.unwrap_or_else(|| self.alloc_agent_door());
        let name_index = self.alloc_agent_name_index();
        self.agent_seq = self.agent_seq.wrapping_add(1);
        // TS suffixes a random UUID slice; any unique suffix serves (non-sim).
        let id = format!("{AGENT_ID_PREFIX}{name_index}-{:08x}", self.agent_seq);
        let (x, z, yaw) = agent_door_spawn(&self.collision.map, door);
        let resolved =
            self.collision
                .resolve_position(x, z, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
        let p = self.add_player(
            id.clone(),
            format!("agent{name_index}"),
            door,
            EntityRole::Agent,
            tick,
        )?;
        p.reset_for_spawn(resolved.x, resolved.z, yaw, tick);
        // Grey agents never run dry, wear the dome set and use no skills.
        p.unlimited_ammo = true;
        p.equipment = agent_player_equipment();
        p.owned_abilities = Some(Vec::new());
        p.skill_loadout = Some(Vec::new());
        Some(id)
    }

    /// TS `allocAgentDoor`: first agent of the match takes a coin flip on the
    /// agents stream, later ones alternate.
    fn alloc_agent_door(&mut self) -> Team {
        let door = match self.next_agent_door {
            Some(d) => d,
            None => {
                if self.rng.agents.next_f64() < 0.5 {
                    Team::A
                } else {
                    Team::B
                }
            }
        };
        self.next_agent_door = Some(match door {
            Team::A => Team::B,
            Team::B => Team::A,
        });
        door
    }

    /// TS `allocAgentNameIndex`: lowest `n` not used by any `agent<n>` name.
    fn alloc_agent_name_index(&self) -> u32 {
        let used: Vec<u32> = self
            .players
            .iter()
            .filter_map(|p| {
                let lower = p.name.to_ascii_lowercase();
                let digits = lower.strip_prefix("agent")?;
                (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| digits.parse().ok())
                    .flatten()
            })
            .collect();
        let mut n = 1;
        while used.contains(&n) {
            n += 1;
        }
        n
    }

    /// TS `pruneDeadAgents`: remove dead agents (they never respawn). When the
    /// last one goes, start the door power-up. Run after the tick's combat is
    /// broadcast so clients still see the kill. Returns removed ids.
    pub fn prune_dead_agents(&mut self, tick: u32) -> Vec<String> {
        let had_agents = self.agent_count() > 0;
        let removed: Vec<String> = self
            .players
            .iter()
            .filter(|p| p.role == EntityRole::Agent && !p.alive)
            .map(|p| p.id.clone())
            .collect();
        for id in &removed {
            self.remove_player(id);
        }
        if had_agents && self.agent_count() == 0 && !self.match_over {
            // TS `reopenDoorsAfterAgentsCleared`.
            self.doors_power_up_until_tick = Some(tick.saturating_add(DOOR_POWER_UP_TICKS));
        }
        removed
    }

    /// TS `clearAgents`: drop every agent (match restart) and reset the door
    /// rotation and edge latch. Returns removed ids.
    pub fn clear_agents(&mut self) -> Vec<String> {
        let removed: Vec<String> = self
            .players
            .iter()
            .filter(|p| p.role == EntityRole::Agent)
            .map(|p| p.id.clone())
            .collect();
        for id in &removed {
            self.remove_player(id);
        }
        self.next_agent_door = None;
        self.prev_doors_open = None;
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_roll_matches_ts_weights() {
        assert_eq!(roll_agents_per_door_close(0.0), 1);
        assert_eq!(roll_agents_per_door_close(0.449), 1);
        assert_eq!(roll_agents_per_door_close(0.45), 2);
        assert_eq!(roll_agents_per_door_close(0.799), 2);
        assert_eq!(roll_agents_per_door_close(0.8), 3);
        assert_eq!(roll_agents_per_door_close(f64::NAN), 1);
        assert_eq!(roll_agents_per_door_close(-1.0), 1);
    }
}
