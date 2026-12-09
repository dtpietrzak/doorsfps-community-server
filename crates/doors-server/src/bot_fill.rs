//! Team bots for open rooms: the fill, pool and churn half of
//! `server-community/bots/BotManager.ts`.
//!
//! Fill keeps humans + bots at the autofill target. On an official open room
//! a population director (the official host) also pushes catalog identities into
//! a queue here (`putPoolIdentities`), turns churn on (`setChurnPolicy`) and
//! seeds map votes (`setVoteSeedPolicy`). The room still decides when a pawn
//! is added or removed. The next added pawn takes the next queued identity
//! (a pool pawn), and a `botN` fill pawn is used when the queue is empty.
//!
//! While the team totals are uneven, one temporary balance bot (`"bot"`) sits
//! on the lighter side. It is not a fill pawn: `fill_count`, the churn math and
//! the team counts all leave it out.
//!
//! Not ported: the CLI auto-fill switch and the open admission batch.

use crate::bot_apply::BotApplier;
use crate::bot_worker::BotWorkerHandle;
use crate::dynamic_arena::BotDifficulty;
use crate::host_channel::{
    ChurnPolicy, HostToDirector, IdentityAccept, IdentityDropReason, PawnRemoveReason, PoolIdentity,
    VoteSeedPolicy,
};
use crate::profile::MMS_RANK_IDS;
use crate::raid::RaidBotSpawn;
use crate::room::{WirePlayerMode, player_to_wire};
use crate::room_rules::{self, MatchRules, Out};
use doors_bot_protocol::{BotDefinition, BotRole};
use doors_net::{ByteWriter, TeamChangeReason, encode_player_joined, encode_player_left};
use doors_sim::{EntityRole, PlayerManager, RAID_BOT_HEALTH_SCALE, Team};
use std::collections::HashSet;

/// TS `() => number` in [0, 1).
pub type FillRand = Box<dyn FnMut() -> f64 + Send>;

/// `mulberry32`, the stream the room seeds its churn rolls with.
pub fn mulberry32(seed: u32) -> impl FnMut() -> f64 + Send {
    let mut a = seed;
    move || {
        a = a.wrapping_add(0x6D2B_79F5);
        let mut t = a;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

/// `ManagedBot` for a team pawn (fill or pool).
#[derive(Debug, Clone)]
struct Pawn {
    id: String,
    name_index: u32,
    /// Set on a pool pawn: the identity it took.
    pool_identity_id: Option<String>,
}

/// TS `BotFillPolicy` + the churn / pool state of `BotManager`.
pub(crate) struct BotFill {
    pub(crate) defs: Vec<BotDefinition>,
    pub(crate) worker: Option<BotWorkerHandle>,
    pub(crate) next_seq: u32,
    pub(crate) seed: u32,
    /// Picks the grey agents' brain profile.
    pub(crate) difficulty: BotDifficulty,
    /// Per-tick hold / look interp of released decisions (`bot_apply.rs`).
    pub(crate) apply: BotApplier,
    /// TS `fill.noBotsOnEmptyServer`. Official open rooms run with it off.
    no_bots_on_empty_server: bool,
    /// TS `manualExtra`: admin kicks lower the target so the slot is not
    /// refilled at once.
    manual_extra: i64,
    /// TS `churnOffset`: drift inside the churn band.
    churn_offset: i64,
    churn: Option<ChurnPolicy>,
    churn_initialized: bool,
    next_leave_at_ms: f64,
    next_join_at_ms: f64,
    vote_seed: Option<VoteSeedPolicy>,
    /// Queued identities waiting for the next fill. Capped at `pool_cap`.
    pool: Vec<PoolIdentity>,
    pool_cap: usize,
    /// Team pawns in add order (TS `bots` map order).
    pawns: Vec<Pawn>,
    /// Roster events for the director (`poolListener`). The room drains them.
    events: Vec<HostToDirector>,
    /// Churn delay rolls (TS `rand`).
    rand: FillRand,
    /// Human mirror rolls (TS `mirrorRoll`).
    mirror_roll: FillRand,
    /// Pawn id suffixes (TS `crypto.randomUUID().slice(0, 8)`).
    id_rand: FillRand,
}

impl BotFill {
    pub(crate) fn new(
        worker: Option<BotWorkerHandle>,
        seed: u32,
        difficulty: BotDifficulty,
        no_bots_on_empty_server: bool,
    ) -> Self {
        Self::with_rands(
            worker,
            seed,
            difficulty,
            no_bots_on_empty_server,
            Box::new(mulberry32(seed ^ 0x5EED_C4A1)),
            Box::new(mulberry32(seed ^ 0x0313_0F3D)),
        )
    }

    pub(crate) fn with_rands(
        worker: Option<BotWorkerHandle>,
        seed: u32,
        difficulty: BotDifficulty,
        no_bots_on_empty_server: bool,
        rand: FillRand,
        mirror_roll: FillRand,
    ) -> Self {
        Self {
            defs: Vec::new(),
            worker,
            next_seq: 0,
            seed,
            difficulty,
            apply: BotApplier::new(),
            no_bots_on_empty_server,
            manual_extra: 0,
            churn_offset: 0,
            churn: None,
            churn_initialized: false,
            next_leave_at_ms: 0.0,
            next_join_at_ms: 0.0,
            vote_seed: None,
            pool: Vec::new(),
            pool_cap: 32,
            pawns: Vec::new(),
            events: Vec::new(),
            rand,
            mirror_roll,
            id_rand: Box::new(mulberry32(seed ^ 0x1D5E_ED00)),
        }
    }

    fn next_random_seed(&mut self) -> u32 {
        self.next_seq += 1;
        self.seed.wrapping_add(self.next_seq.wrapping_mul(97))
    }

    fn sync_worker(&self) {
        if let Some(w) = &self.worker {
            w.synchronize_bots(self.defs.clone());
        }
    }

    // --- director-facing (`HostControl`) --------------------------------------

    /// `setChurnPolicy`. `None` zeros the offset. Enabling from off leaves the
    /// next [`Self::tick_churn`] to roll the delays.
    pub(crate) fn set_churn_policy(&mut self, policy: Option<ChurnPolicy>) {
        let was = self.churn.is_some();
        self.churn = policy;
        if policy.is_none() {
            self.churn_offset = 0;
            self.churn_initialized = false;
            return;
        }
        if !was {
            self.churn_initialized = false;
        }
    }

    pub(crate) fn set_vote_seed_policy(&mut self, policy: Option<VoteSeedPolicy>) {
        self.vote_seed = policy;
    }

    /// `setPoolCap`: drops from the back with `pool-full`.
    pub(crate) fn set_pool_cap(&mut self, cap: usize) {
        self.pool_cap = cap;
        while self.pool.len() > self.pool_cap {
            let Some(dropped) = self.pool.pop() else { break };
            self.events.push(HostToDirector::IdentityDropped {
                identity_id: dropped.id,
                reason: IdentityDropReason::PoolFull,
            });
        }
    }

    /// `putPoolIdentities`. An identity already queued or already on a pawn is
    /// accepted again without a second copy.
    pub(crate) fn put_pool_identities(
        &mut self,
        pm: &mut PlayerManager,
        identities: Vec<PoolIdentity>,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> IdentityAccept {
        self.sweep_taken_pool_names(pm);
        let mut result = IdentityAccept::default();
        let mut seen: HashSet<String> = self.pool.iter().map(|r| r.id.clone()).collect();
        seen.extend(self.pawns.iter().filter_map(|p| p.pool_identity_id.clone()));
        let mut queued_names: HashSet<String> = self.pool.iter().map(|r| name_key(&r.name)).collect();
        for identity in identities {
            if seen.contains(&identity.id) {
                result.accepted.push(identity.id);
                continue;
            }
            if self.pool.len() >= self.pool_cap {
                result.dropped.push((identity.id, IdentityDropReason::PoolFull));
                continue;
            }
            let key = name_key(&identity.name);
            if queued_names.contains(&key) || is_name_taken(pm, &identity.name) {
                result.dropped.push((identity.id, IdentityDropReason::NameTaken));
                continue;
            }
            queued_names.insert(key);
            seen.insert(identity.id.clone());
            result.accepted.push(identity.id.clone());
            self.pool.push(identity);
        }
        self.swap_fill_for_pool(pm, tick, out);
        result
    }

    /// `swapFillForPool`: while no human can see it, trade each `botN` for a
    /// queued identity. The count stays the same.
    fn swap_fill_for_pool(&mut self, pm: &mut PlayerManager, tick: u32, out: &mut Vec<Out>) {
        if self.pool.is_empty() || room_rules::human_count(pm) > 0 {
            return;
        }
        let fill_ids: Vec<String> = self
            .pawns
            .iter()
            .filter(|p| p.pool_identity_id.is_none())
            .map(|p| p.id.clone())
            .collect();
        let mut changed = false;
        for id in fill_ids {
            if self.pool.is_empty() {
                break;
            }
            // The freed slot leaves its team lighter, so the new pawn lands there.
            self.remove_by_id(pm, &id, PawnRemoveReason::Churn, out);
            changed = true;
            if !self.add_one(pm, tick, out) {
                break;
            }
        }
        if changed {
            self.sync_worker();
        }
    }

    /// `setPawnPing`: pool pawns only, clamped to 0..=9999.
    pub(crate) fn set_pawn_ping(&self, pm: &mut PlayerManager, pawn_id: &str, ping_ms: f64) {
        let is_pool = self
            .pawns
            .iter()
            .any(|p| p.id == pawn_id && p.pool_identity_id.is_some());
        if !is_pool || !ping_ms.is_finite() {
            return;
        }
        if let Some(p) = pm.get_player_mut(pawn_id) {
            p.ping_ms = ping_ms.round().clamp(0.0, 9999.0);
        }
    }

    /// `poolPawnIds`: live pawns that took a pool identity, in add order.
    pub(crate) fn pool_pawn_ids(&self) -> Vec<String> {
        self.pawns
            .iter()
            .filter(|p| p.pool_identity_id.is_some())
            .map(|p| p.id.clone())
            .collect()
    }

    /// `MapVote.seedPlayerSimVotes`: ballots for a share of the pool pawns
    /// when a vote opens. Nothing without a vote-seed policy.
    pub(crate) fn seed_map_votes(&mut self, map_names: &[String]) -> Vec<(String, String)> {
        let Some(share) = self.vote_seed else { return Vec::new() };
        let pawns = self.pool_pawn_ids();
        seed_pool_map_votes(&pawns, map_names, share, &mut *self.rand)
    }

    /// Roster events since the last call, for the director.
    pub(crate) fn take_events(&mut self) -> Vec<HostToDirector> {
        std::mem::take(&mut self.events)
    }

    // --- fill math -------------------------------------------------------------

    /// `fillBotCount`: every team pawn except the balance bot.
    pub(crate) fn fill_count(&self) -> usize {
        self.pawns.len()
    }

    #[cfg(test)]
    pub(crate) fn churn_offset(&self) -> i64 {
        self.churn_offset
    }

    fn empty_and_strict(&self, humans: usize) -> bool {
        humans == 0 && self.no_bots_on_empty_server
    }

    /// `autofillBase`: `minPlayers - humans`.
    fn autofill_base(&self, min_players: usize, humans: usize) -> i64 {
        if self.empty_and_strict(humans) {
            return 0;
        }
        min_players.saturating_sub(humans) as i64
    }

    /// `desiredBotCount`.
    fn desired_bot_count(&self, min_players: usize, humans: usize) -> usize {
        if self.empty_and_strict(humans) {
            return 0;
        }
        (self.autofill_base(min_players, humans) + self.manual_extra + self.churn_offset).max(0) as usize
    }

    /// `reconcile`: add or remove team pawns to the desired count, never past
    /// `max_players - humans`, then level bot teams, place or drop the balance
    /// bot, and snap `manualExtra` to what is actually there.
    pub(crate) fn reconcile(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        max_players: usize,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        let humans = room_rules::human_count(pm);
        if self.empty_and_strict(humans) {
            self.manual_extra = 0;
            self.churn_offset = 0;
        }
        self.clamp_churn_offset();
        let free = max_players.saturating_sub(humans);
        // Keep a slot for the balance bot so fill does not crowd it out.
        let (a, b) = room_rules::team_counts(pm);
        let reserved = usize::from(wants_balance_bot(rules) && a != b);
        let desired = self
            .desired_bot_count(rules.autofill_bots, humans)
            .min(free.saturating_sub(reserved));
        let mut changed = false;
        while self.fill_count() > desired {
            if !self.remove_one(pm, None, PawnRemoveReason::Churn, out) {
                break;
            }
            changed = true;
        }
        while self.fill_count() < desired {
            if !self.add_one(pm, tick, out) {
                break;
            }
            changed = true;
        }
        room_rules::rebalance_bot_teams(pm, tick, out);
        changed |= self.reconcile_balance_bot(pm, rules, max_players, tick, out);
        if changed {
            self.sync_worker();
        }
        self.sync_manual_extra(rules.autofill_bots, humans);
    }

    /// `reconcileBalanceBot`: exactly one `"bot"` on the lighter team while
    /// the totals are uneven, none while they are even. Returns whether the
    /// roster changed. Does not sync the worker.
    fn reconcile_balance_bot(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        max_players: usize,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> bool {
        let existing = pm
            .players
            .iter()
            .find(|p| room_rules::is_balance_bot(p))
            .map(|p| (p.id.clone(), p.team));
        let (a, b) = room_rules::team_counts(pm);
        let wanted = wants_balance_bot(rules)
            && !self.empty_and_strict(room_rules::human_count(pm))
            && a != b;
        let light = if a < b { Team::A } else { Team::B };
        match existing {
            Some((id, _)) if !wanted => {
                self.defs.retain(|d| d.id != id);
                pm.remove_player(&id);
                announce_left(&id, out);
                true
            }
            Some((id, team)) => {
                if team != light {
                    room_rules::move_to_team(pm, &id, light, tick);
                    if let Some(f) = room_rules::team_changed_frame(pm, &id, TeamChangeReason::None, tick) {
                        out.push(Out::All(f));
                    }
                }
                false
            }
            None if wanted => self.spawn_balance_bot(pm, light, max_players, tick, out),
            None => false,
        }
    }

    fn spawn_balance_bot(
        &mut self,
        pm: &mut PlayerManager,
        team: Team,
        max_players: usize,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> bool {
        let roster = pm.players.iter().filter(|p| p.role != EntityRole::Agent).count();
        // A human may have claimed the name.
        if roster >= max_players || is_name_taken(pm, BALANCE_BOT_NAME) {
            return false;
        }
        let id = format!("{}{}", room_rules::BALANCE_BOT_ID_PREFIX, self.id_suffix());
        let Some(p) = pm.add_player(id.clone(), BALANCE_BOT_NAME.into(), team, EntityRole::Bot, tick) else {
            return false;
        };
        p.clear_skills();
        let random_seed = self.next_random_seed();
        self.defs.push(BotDefinition {
            id: id.clone(),
            role: BotRole::Balance,
            profile: "balance-bot".into(),
            random_seed,
            profile_data: None,
        });
        announce_joined(pm, &id, tick, out);
        true
    }

    /// `syncManualExtra`: `actual = auto + manualExtra + churnOffset`.
    fn sync_manual_extra(&mut self, min_players: usize, humans: usize) {
        if self.empty_and_strict(humans) {
            self.manual_extra = 0;
            self.churn_offset = 0;
            return;
        }
        self.manual_extra =
            self.fill_count() as i64 - self.autofill_base(min_players, humans) - self.churn_offset;
    }

    fn clamp_churn_offset(&mut self) {
        match self.churn {
            None => self.churn_offset = 0,
            Some(p) => self.churn_offset = self.churn_offset.clamp(-p.band, p.band),
        }
    }

    /// `rollChurnDelayMs`.
    fn roll_churn_delay_ms(&mut self) -> f64 {
        let min = self.churn.map_or(0, |p| p.min_delay_ms);
        let max = self.churn.map_or(0, |p| p.max_delay_ms).max(min);
        let span = (max - min) as f64;
        min as f64 + ((self.rand)() * (span + 1.0)).floor()
    }

    /// `tickChurn`: independent leave / join timers; the count stays inside
    /// autofill base ± band. Call once a tick with wall-clock ms.
    pub(crate) fn tick_churn(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        max_players: usize,
        now_ms: f64,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        let Some(policy) = self.churn else { return };
        let humans = room_rules::human_count(pm);
        if self.empty_and_strict(humans) {
            self.churn_offset = 0;
            self.churn_initialized = false;
            return;
        }
        if !self.churn_initialized {
            self.next_leave_at_ms = now_ms + self.roll_churn_delay_ms();
            self.next_join_at_ms = now_ms + self.roll_churn_delay_ms();
            self.churn_initialized = true;
        }
        let base = self.autofill_base(rules.autofill_bots, humans);
        let mut dirty = false;
        if now_ms >= self.next_leave_at_ms {
            // `tryChurnLeave`.
            let floor = (base + self.manual_extra - policy.band).max(0);
            if (self.fill_count() as i64) > floor && self.churn_offset > -policy.band {
                self.churn_offset -= 1;
                dirty = true;
            }
            self.next_leave_at_ms = now_ms + self.roll_churn_delay_ms();
        }
        if now_ms >= self.next_join_at_ms {
            // `tryChurnJoin`.
            let ceil = base + self.manual_extra + policy.band;
            let free = max_players.saturating_sub(humans + self.fill_count());
            if free > 0 && (self.fill_count() as i64) < ceil && self.churn_offset < policy.band {
                self.churn_offset += 1;
                dirty = true;
            }
            self.next_join_at_ms = now_ms + self.roll_churn_delay_ms();
        }
        if dirty {
            self.reconcile(pm, rules, max_players, tick, out);
        }
    }

    /// `onHumanJoined` / `onHumanLeft` for `count` humans that joined or left
    /// together. With no churn policy this is a plain reconcile. With one, the
    /// pawn count stays inside the band and `humanMirrorChance` of the time a
    /// join drops a pawn (a leave adds one).
    ///
    /// TS reconciles after each human. A batch here steps the human count one
    /// at a time and reconciles once at the end.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_human_roster_change(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        max_players: usize,
        joined: bool,
        count: usize,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        self.sweep_taken_pool_names(pm);
        let humans_now = room_rules::human_count(pm);
        if let Some(policy) = self.churn {
            let mut prev_count = self.fill_count() as i64;
            for step in 0..count.max(1) {
                // Human count right after this step's join or leave.
                let left_after = count.max(1) - 1 - step;
                let humans = if joined {
                    humans_now.saturating_sub(left_after)
                } else {
                    humans_now + left_after
                };
                prev_count = self.mirror_step(policy, rules.autofill_bots, humans, joined, prev_count);
            }
        }
        self.reconcile(pm, rules, max_players, tick, out);
    }

    /// One `onHumanRosterChange` with a policy. Returns the target count.
    fn mirror_step(
        &mut self,
        policy: ChurnPolicy,
        min_players: usize,
        humans: usize,
        joined: bool,
        prev_count: i64,
    ) -> i64 {
        if self.empty_and_strict(humans) {
            self.churn_offset = 0;
            self.manual_extra = 0;
            return 0;
        }
        let band = policy.band;
        let prev_humans = if joined { humans.saturating_sub(1) } else { humans + 1 };
        let prev_center = self.autofill_base(min_players, prev_humans) + self.manual_extra;
        let was_at_min = prev_count <= (prev_center - band).max(0);
        let was_at_max = prev_count >= prev_center + band;

        let center = self.autofill_base(min_players, humans) + self.manual_extra;
        let floor = (center - band).max(0);
        let ceil = center + band;

        let mut target = prev_count;
        if target == 0 && center > 0 && joined {
            target = center;
        } else {
            target = target.max(floor).min(ceil);
        }
        if (self.mirror_roll)() < policy.human_mirror_chance {
            if joined && target > floor && !was_at_min {
                target -= 1;
            } else if !joined && target < ceil && !was_at_max {
                target += 1;
            }
        }
        self.churn_offset = (target - center).clamp(-band, band);
        target
    }

    // --- roster ---------------------------------------------------------------

    /// `allocNameIndex`: lowest n not used by a pawn or a player named `botN`.
    fn alloc_name_index(&self, pm: &PlayerManager) -> u32 {
        let mut used: HashSet<u32> = self.pawns.iter().map(|p| p.name_index).collect();
        for p in &pm.players {
            if let Some(n) = bot_name_number(&p.name) {
                used.insert(n);
            }
        }
        let mut n = 1;
        while used.contains(&n) {
            n += 1;
        }
        n
    }

    fn id_suffix(&mut self) -> String {
        let a = ((self.id_rand)() * 4_294_967_296.0) as u32;
        format!("{a:08x}")
    }

    /// `addOneBot`: the next queued identity, else a `botN` fill pawn.
    fn add_one(&mut self, pm: &mut PlayerManager, tick: u32, out: &mut Vec<Out>) -> bool {
        self.sweep_taken_pool_names(pm);
        let name_index = self.alloc_name_index(pm);
        let id = format!("bot:{name_index}-{}", self.id_suffix());
        while !self.pool.is_empty() {
            let identity = self.pool.remove(0);
            if is_name_taken(pm, &identity.name) {
                self.events.push(HostToDirector::IdentityDropped {
                    identity_id: identity.id,
                    reason: IdentityDropReason::NameTaken,
                });
                continue;
            }
            if !self.spawn_pool_pawn(pm, &id, name_index, &identity, tick, out) {
                return false;
            }
            self.events.push(HostToDirector::PawnTook {
                identity_id: identity.id,
                pawn_id: id,
            });
            return true;
        }
        let mut index = name_index;
        if is_name_taken(pm, &format!("bot{index}")) {
            index = self.alloc_name_index(pm);
            if is_name_taken(pm, &format!("bot{index}")) {
                return false;
            }
        }
        self.spawn_fill_pawn(pm, &id, index, tick, out)
    }

    /// `pickBalancedTeam`: fewer total players, tie -> A.
    fn balanced_team(pm: &PlayerManager) -> Team {
        let (a, b) = room_rules::team_counts(pm);
        if b < a { Team::B } else { Team::A }
    }

    /// `spawnCommunityBot`: `botN`, no skills.
    fn spawn_fill_pawn(
        &mut self,
        pm: &mut PlayerManager,
        id: &str,
        name_index: u32,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> bool {
        let team = Self::balanced_team(pm);
        let Some(p) = pm.add_player(id.to_owned(), format!("bot{name_index}"), team, EntityRole::Bot, tick) else {
            return false;
        };
        p.clear_skills();
        let random_seed = self.next_random_seed();
        self.defs.push(BotDefinition {
            id: id.to_owned(),
            role: BotRole::Fill,
            // TS `brainProfile`: a fill bot's config id.
            profile: "community".into(),
            random_seed,
            profile_data: None,
        });
        self.pawns.push(Pawn { id: id.to_owned(), name_index, pool_identity_id: None });
        announce_joined(pm, id, tick, out);
        true
    }

    /// `spawnManagedBot` with `poolAddBotOpts`: the identity's name, account,
    /// look, progression, skills and first ping.
    fn spawn_pool_pawn(
        &mut self,
        pm: &mut PlayerManager,
        id: &str,
        name_index: u32,
        identity: &PoolIdentity,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> bool {
        let team = Self::balanced_team(pm);
        let Some(p) = pm.add_player(id.to_owned(), identity.name.clone(), team, EntityRole::Bot, tick) else {
            return false;
        };
        if let Some(equipment) = identity.equipment {
            p.equipment = equipment;
        }
        p.account_user_id = identity.account_id.clone();
        p.pool_account = identity.account_id.is_some();
        if let Some(xp) = identity.xp {
            p.xp = xp.clamp(0, i64::from(u32::MAX)) as u32;
        }
        p.founder_badge = identity.founder_badge;
        if let Some(rank) = identity.rank_id.as_deref().filter(|r| MMS_RANK_IDS.contains(r)) {
            p.mms_rank_id = Some(rank.to_owned());
        }
        if let Some(skills) = &identity.skills {
            p.set_owned_abilities(Some(&skills.owned_abilities));
            p.set_skill_loadout(Some(&skills.skill_loadout));
        }
        if let Some(ping) = identity.initial_ping_ms {
            p.ping_ms = ping as f64;
        }
        let random_seed = self.next_random_seed();
        self.defs.push(BotDefinition {
            id: id.to_owned(),
            role: BotRole::Pool,
            // TS `brainProfile`: a pool pawn's own profile.
            profile: identity.profile.clone(),
            random_seed,
            profile_data: identity.profile_data.clone(),
        });
        self.pawns.push(Pawn {
            id: id.to_owned(),
            name_index,
            pool_identity_id: Some(identity.id.clone()),
        });
        announce_joined(pm, id, tick, out);
        true
    }

    /// `sweepTakenPoolNames`: a human took a queued name.
    fn sweep_taken_pool_names(&mut self, pm: &PlayerManager) {
        if self.pool.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(self.pool.len());
        for row in std::mem::take(&mut self.pool) {
            if is_name_taken(pm, &row.name) {
                self.events.push(HostToDirector::IdentityDropped {
                    identity_id: row.id,
                    reason: IdentityDropReason::NameTaken,
                });
            } else {
                kept.push(row);
            }
        }
        self.pool = kept;
    }

    /// `removeOneBot`: `preferred` team first, then the heavier team (on a
    /// tie, the team with fewer humans), then anyone. Highest name index.
    fn remove_one(
        &mut self,
        pm: &mut PlayerManager,
        preferred: Option<Team>,
        reason: PawnRemoveReason,
        out: &mut Vec<Out>,
    ) -> bool {
        let pick = |team: Option<Team>| -> Option<String> {
            self.pawns
                .iter()
                .filter(|pawn| {
                    team.is_none_or(|t| pm.get_player(&pawn.id).is_some_and(|p| p.team == t))
                })
                .max_by_key(|pawn| pawn.name_index)
                .map(|pawn| pawn.id.clone())
        };
        let victim = preferred.and_then(|t| pick(Some(t))).or_else(|| {
            let (a, b) = room_rules::team_counts(pm);
            let (ha, hb) = room_rules::human_team_counts(pm);
            let heavy = if b > a {
                Team::B
            } else if a > b {
                Team::A
            } else if hb < ha {
                Team::B
            } else {
                Team::A
            };
            pick(Some(heavy)).or_else(|| pick(None))
        });
        let Some(id) = victim else { return false };
        self.remove_by_id(pm, &id, reason, out)
    }

    /// `removeBotById` for a team pawn. Does not sync the worker.
    fn remove_by_id(
        &mut self,
        pm: &mut PlayerManager,
        id: &str,
        reason: PawnRemoveReason,
        out: &mut Vec<Out>,
    ) -> bool {
        let Some(at) = self.pawns.iter().position(|p| p.id == id) else {
            return false;
        };
        let pawn = self.pawns.remove(at);
        self.defs.retain(|d| d.id != id);
        pm.remove_player(id);
        if let Some(identity_id) = pawn.pool_identity_id {
            self.events.push(HostToDirector::PawnRemoved {
                identity_id,
                pawn_id: pawn.id,
                reason,
            });
        }
        announce_left(id, out);
        true
    }

    /// TS `BotManager.kickBot`: remove one bot without refilling its slot.
    pub(crate) fn kick(&mut self, pm: &mut PlayerManager, id: &str, out: &mut Vec<Out>) -> bool {
        let Some(role) = pm.get_player(id).map(|p| p.role) else {
            return false;
        };
        if role == EntityRole::Human {
            return false;
        }
        if self.pawns.iter().any(|p| p.id == id) {
            self.manual_extra -= 1;
            self.remove_by_id(pm, id, PawnRemoveReason::Rebalance, out);
        } else {
            if !pm.remove_player(id) {
                return false;
            }
            self.defs.retain(|d| d.id != id);
            announce_left(id, out);
        }
        self.sync_worker();
        true
    }

    // --- agents, raid pawns, zombies -------------------------------------------

    /// New grey agents: `PlayerJoined` + a worker definition. Stopgap brain:
    /// the worker runs its usual brain with the `agent` role (full agent AI
    /// parity is Milestone B).
    pub(crate) fn agents_joined(&mut self, pm: &PlayerManager, ids: &[String], tick: u32, out: &mut Vec<Out>) {
        for id in ids {
            if pm.get_player(id).is_none() {
                continue;
            }
            let random_seed = self.next_random_seed();
            self.defs.push(BotDefinition {
                id: id.clone(),
                role: BotRole::Agent,
                // TS `brainProfile`: `agentBrainConfigFor(difficulty)`.
                profile: self.difficulty.agent_profile().into(),
                random_seed,
                profile_data: None,
            });
            announce_joined(pm, id, tick, out);
        }
        if !ids.is_empty() {
            self.sync_worker();
        }
    }

    /// Agents already removed from the roster: `PlayerLeft` + drop the worker
    /// definition.
    pub(crate) fn agents_left(&mut self, ids: &[String], out: &mut Vec<Out>) {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            announce_left(id, out);
        }
        self.defs.retain(|d| !ids.contains(&d.id));
        self.sync_worker();
    }

    /// Zombies the runtime already added or removed. Does not change the fill target.
    pub(crate) fn note_zombies(
        &mut self,
        pm: &PlayerManager,
        joined: &[String],
        left: &[String],
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        if joined.is_empty() && left.is_empty() {
            return;
        }
        for id in left {
            announce_left(id, out);
        }
        self.defs.retain(|d| !left.iter().any(|gone| gone == &d.id));
        for id in joined {
            if pm.get_player(id).is_none() {
                continue;
            }
            let random_seed = self.next_random_seed();
            self.defs.push(BotDefinition {
                id: id.clone(),
                role: BotRole::Raid,
                // TS `brainProfile`: raid role on `ZOMBIE_BOT_CONFIG` → "zombie".
                profile: "zombie".into(),
                random_seed,
                profile_data: None,
            });
            announce_joined(pm, id, tick, out);
        }
        self.sync_worker();
    }

    /// Directed raid pawns. Health is `round((max ?? 100) * 0.75)` after the
    /// constructor's 100. Model scale is wire `scale` only, not `scale_y`.
    pub(crate) fn add_raid_bots(
        &mut self,
        pm: &mut PlayerManager,
        specs: &[RaidBotSpawn],
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        let mut changed = false;
        for spec in specs {
            let health = (spec.max_health.unwrap_or(100.0) * RAID_BOT_HEALTH_SCALE).round();
            let Some(player) =
                pm.add_player(spec.id.clone(), spec.name.clone(), spec.team, EntityRole::RaidBot, tick)
            else {
                continue;
            };
            // TS `addDirectedBot`: no skills.
            player.clear_skills();
            player.health = health;
            player.max_health = health;
            if let Some(scale) = spec.model_scale {
                player.scale = scale.max(0.1);
            }
            if let Some(speed) = spec.move_speed_scale {
                player.move_speed_scale = speed.max(0.1);
            }
            let random_seed = self.next_random_seed();
            self.defs.push(BotDefinition {
                id: spec.id.clone(),
                role: BotRole::Raid,
                profile: if spec.allow_random_stops { "raid" } else { "raid-no-stops" }.into(),
                random_seed,
                profile_data: None,
            });
            announce_joined(pm, &spec.id, tick, out);
            changed = true;
        }
        if changed {
            self.sync_worker();
        }
    }
}

const BALANCE_BOT_NAME: &str = "bot";

/// Ranked rooms and rooms with bots turned off never get a balance bot.
fn wants_balance_bot(rules: MatchRules) -> bool {
    !rules.ranked && rules.autofill_bots > 0
}

/// `poolMapVoteCount`: an inclusive integer count in
/// `[minShare, maxShare]` of `pawn_count`.
pub(crate) fn pool_map_vote_count(pawn_count: usize, share: VoteSeedPolicy, rand: &mut dyn FnMut() -> f64) -> usize {
    let n = pawn_count as f64;
    if pawn_count == 0 {
        return 0;
    }
    let clamp = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let min = clamp(share.min_share);
    let max = clamp(share.max_share).max(min);
    let mut lo = (n * min).ceil();
    let mut hi = (n * max).floor();
    // n=1 has no integer in [20%, 80%]; widen to the nearest inclusive bounds.
    if hi < lo {
        lo = (n * min).floor();
        hi = (n * max).ceil();
    }
    lo = lo.min(n).max(0.0);
    hi = hi.min(n).max(lo);
    (lo + (rand() * (hi - lo + 1.0)).floor()) as usize
}

/// `seedPoolMapVotes`: a random subset of pool pawns, each with a random map.
/// Returned in pick order.
pub(crate) fn seed_pool_map_votes(
    pawn_ids: &[String],
    map_names: &[String],
    share: VoteSeedPolicy,
    rand: &mut dyn FnMut() -> f64,
) -> Vec<(String, String)> {
    if pawn_ids.is_empty() || map_names.is_empty() {
        return Vec::new();
    }
    let count = pool_map_vote_count(pawn_ids.len(), share, rand);
    if count == 0 {
        return Vec::new();
    }
    let mut order = pawn_ids.to_vec();
    for i in (1..order.len()).rev() {
        let j = (rand() * (i as f64 + 1.0)).floor() as usize;
        order.swap(i, j);
    }
    order
        .into_iter()
        .take(count)
        .map(|pid| {
            let map = map_names[(rand() * map_names.len() as f64).floor() as usize].clone();
            (pid, map)
        })
        .collect()
}

/// TS `playerNameKey` (`toLocaleLowerCase`).
fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// `PlayerManager.isNameTaken`.
fn is_name_taken(pm: &PlayerManager, name: &str) -> bool {
    let key = name_key(name);
    pm.players.iter().any(|p| name_key(&p.name) == key)
}

/// `/^bot(\d+)$/i`.
fn bot_name_number(name: &str) -> Option<u32> {
    let rest = name.get(..3).filter(|p| p.eq_ignore_ascii_case("bot")).map(|_| &name[3..])?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn announce_joined(pm: &PlayerManager, id: &str, tick: u32, out: &mut Vec<Out>) {
    if let Some(p) = pm.get_player(id) {
        let wire = player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map);
        let mut w = ByteWriter::with_capacity(256);
        encode_player_joined(&mut w, &wire);
        out.push(Out::All(w.into_vec()));
    }
}

fn announce_left(id: &str, out: &mut Vec<Out>) {
    let mut w = ByteWriter::with_capacity(32);
    encode_player_left(&mut w, id);
    out.push(Out::All(w.into_vec()));
}

#[cfg(test)]
mod tests {
    //! Ports of the fill / churn cases in `BotManager_test.ts` and of
    //! `pool_test.ts` / `poolMapVotes_test.ts`.
    use super::*;
    use crate::host_channel::{PoolIdentitySkills, encode_profile_data};
    use doors_sim::skills::owned_skills_for_level;
    use doors_world::{DoorsMap, MapCollision, WindowBody};
    use std::sync::Arc;

    /// ±1 band, 30% mirror, 30–60 min delays.
    const CHURN: ChurnPolicy = ChurnPolicy {
        band: 1,
        human_mirror_chance: 0.3,
        min_delay_ms: 30 * 60 * 1000,
        max_delay_ms: 60 * 60 * 1000,
    };
    const MAX: usize = 8;

    fn pm() -> PlayerManager {
        let json = r#"{
            "version": 1,
            "name": "Test",
            "bounds": {"minX": -20, "maxX": 20, "minZ": -20, "maxZ": 20},
            "gridSize": 1,
            "walls": [],
            "teamA": {"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3},
            "teamB": {"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}
        }"#;
        let map = DoorsMap::from_json_str(json).expect("map");
        PlayerManager::new(Arc::new(MapCollision::new(map, WindowBody::Human)), 1)
    }

    fn rules(min_players: usize) -> MatchRules {
        MatchRules { ranked: false, raid: false, autofill_bots: min_players }
    }

    /// Values from `seq`, then its last value forever (TS test `seq[min(i, len-1)]`).
    fn seq(values: &[f64]) -> FillRand {
        let values = values.to_vec();
        let mut i = 0;
        Box::new(move || {
            let v = values[i.min(values.len() - 1)];
            i += 1;
            v
        })
    }

    fn fill(no_bots_on_empty_server: bool, mirror: FillRand) -> BotFill {
        BotFill::with_rands(
            None,
            1,
            BotDifficulty::for_official_mode("easy"),
            no_bots_on_empty_server,
            Box::new(|| 0.0),
            mirror,
        )
    }

    /// TS `setupAuthentic`: min 4, `noBotsOnEmptyServer`, churn on.
    fn authentic(mirror: &[f64]) -> (PlayerManager, BotFill) {
        let mut bots = fill(true, seq(mirror));
        bots.set_churn_policy(Some(CHURN));
        (pm(), bots)
    }

    fn add_human(pm: &mut PlayerManager, id: &str) {
        let team = room_rules::join_team(pm, 1);
        pm.add_player(id.into(), id.into(), team, EntityRole::Human, 0).expect("human");
    }

    fn join(pm: &mut PlayerManager, bots: &mut BotFill, id: &str, min: usize) {
        add_human(pm, id);
        bots.on_human_roster_change(pm, rules(min), MAX, true, 1, 0, &mut Vec::new());
    }

    fn leave(pm: &mut PlayerManager, bots: &mut BotFill, id: &str, min: usize) {
        assert!(pm.remove_player(id));
        bots.on_human_roster_change(pm, rules(min), MAX, false, 1, 0, &mut Vec::new());
    }

    fn reconcile(pm: &mut PlayerManager, bots: &mut BotFill, min: usize) {
        bots.reconcile(pm, rules(min), MAX, 0, &mut Vec::new());
    }

    fn bot_names(pm: &PlayerManager) -> Vec<String> {
        let mut names: Vec<String> =
            pm.players.iter().filter(|p| p.role == EntityRole::Bot).map(|p| p.name.clone()).collect();
        names.sort();
        names
    }

    /// `(a, b)` with the balance bot counted, as the scoreboard shows it.
    fn shown(pm: &PlayerManager) -> (usize, usize) {
        let a = pm.players.iter().filter(|p| p.team == Team::A).count();
        (a, pm.players.len() - a)
    }

    #[test]
    fn a_joining_human_takes_the_side_with_fewer_player_sims() {
        let (mut p, mut bots) = pool_harness();
        put(&mut p, &mut bots, (1..=3).map(identity).collect());
        reconcile(&mut p, &mut bots, 3);
        assert_eq!(room_rules::team_counts(&p), (2, 1));
        assert_eq!(shown(&p), (2, 2), "balance bot evens the odd roster");
        add_human(&mut p, "Hu");
        assert_eq!(p.get_player("Hu").unwrap().team, Team::B);
    }

    #[test]
    fn the_balance_bot_fills_the_odd_slot_until_someone_joins() {
        let mut p = pm();
        let mut bots = fill(false, seq(&[0.99]));
        join(&mut p, &mut bots, "h1", 3);
        let def = bots.defs.iter().find(|d| d.role == BotRole::Balance).expect("balance def");
        assert_eq!(def.profile, "balance-bot");
        assert_eq!(bot_names(&p), ["bot", "bot1", "bot2"]);
        assert_eq!(shown(&p), (2, 2));
        assert_eq!(bots.fill_count(), 2, "not a fill pawn");
        // Fill drops to zero for four humans: even teams, no balance bot.
        for id in ["h2", "h3", "h4"] {
            join(&mut p, &mut bots, id, 3);
            let (a, b) = shown(&p);
            assert_eq!(a, b, "after {id}");
        }
        assert!(bot_names(&p).is_empty());
        assert!(bots.defs.is_empty());
    }

    #[test]
    fn no_balance_bot_in_ranked_or_with_bots_off() {
        for rules in [rules(0), MatchRules { ranked: true, raid: false, autofill_bots: 4 }] {
            let mut p = pm();
            let mut bots = fill(true, seq(&[0.99]));
            add_human(&mut p, "h1");
            bots.reconcile(&mut p, rules, MAX, 0, &mut Vec::new());
            assert!(!p.players.iter().any(room_rules::is_balance_bot));
        }
    }

    #[test]
    fn zombies_think_on_the_zombie_brain() {
        let mut p = pm();
        let mut bots = fill(true, seq(&[0.99]));
        p.add_player("z1".into(), "Z1".into(), Team::B, EntityRole::Bot, 0).expect("zombie");
        bots.note_zombies(&p, &["z1".into()], &[], 0, &mut Vec::new());
        let def = bots.defs.iter().find(|d| d.id == "z1").expect("worker definition");
        // TS `brainProfile`: raid role + `ZOMBIE_BOT_CONFIG` -> "zombie".
        assert_eq!(def.profile, "zombie");
        assert!(doors_bot_builtin::config::public_resolve_config(&def.profile).zombie);
    }

    #[test]
    fn empty_server_fill_follows_no_bots_on_empty_server() {
        let mut p = pm();
        let mut strict = fill(true, seq(&[0.99]));
        reconcile(&mut p, &mut strict, 4);
        assert_eq!(strict.fill_count(), 0);

        let mut p = pm();
        let mut open = fill(false, seq(&[0.99]));
        reconcile(&mut p, &mut open, 4);
        assert_eq!(open.fill_count(), 4);
    }

    #[test]
    fn humans_leave_clears_or_keeps_bots() {
        for (strict, after) in [(true, 0), (false, 4)] {
            let mut p = pm();
            let mut bots = fill(strict, seq(&[0.99]));
            add_human(&mut p, "s1");
            reconcile(&mut p, &mut bots, 4);
            assert_eq!(bots.fill_count(), 3);
            p.remove_player("s1");
            reconcile(&mut p, &mut bots, 4);
            assert_eq!(bots.fill_count(), after);
        }
    }

    #[test]
    fn fill_bots_are_named_bot_n_with_no_account_or_ping() {
        let mut p = pm();
        let mut bots = fill(true, seq(&[0.99]));
        add_human(&mut p, "s1");
        reconcile(&mut p, &mut bots, 4);
        assert_eq!(bot_names(&p), ["bot1", "bot2", "bot3"]);
        for b in p.players.iter().filter(|p| p.role == EntityRole::Bot) {
            assert_eq!(b.account_user_id, None);
            assert!(!b.pool_account && !b.is_match_player());
            assert_eq!(b.ping_ms, 0.0);
        }
        assert!(bots.defs.iter().all(|d| d.profile == "community" && d.role == BotRole::Fill));
    }

    #[test]
    fn a_human_named_bot_n_takes_that_index() {
        let mut p = pm();
        let mut bots = fill(true, seq(&[0.99]));
        p.add_player("h".into(), "BOT1".into(), Team::A, EntityRole::Human, 0).unwrap();
        reconcile(&mut p, &mut bots, 3);
        assert_eq!(bot_names(&p), ["bot", "bot2", "bot3"]);
    }

    #[test]
    fn churn_keeps_bot_count_within_base_plus_minus_one() {
        let mut p = pm();
        let mut bots = fill(false, seq(&[0.99]));
        bots.set_churn_policy(Some(CHURN));
        reconcile(&mut p, &mut bots, 4);
        assert_eq!(bots.fill_count(), 4);
        let mut now = 1_000_000.0;
        let mut out = Vec::new();
        // rand = 0: every delay rolls the minimum.
        bots.tick_churn(&mut p, rules(4), MAX, now, 0, &mut out);
        let mut counts = Vec::new();
        for _ in 0..6 {
            now += CHURN.min_delay_ms as f64 + 1.0;
            bots.tick_churn(&mut p, rules(4), MAX, now, 0, &mut out);
            assert!((3..=5).contains(&bots.fill_count()), "{}", bots.fill_count());
            assert!(bots.churn_offset().abs() <= 1);
            counts.push(bots.fill_count());
        }
        // Leave and join both fire on one tick, so it stays at base here.
        assert!(counts.iter().all(|&c| c == 4), "{counts:?}");
    }

    #[test]
    fn churn_leave_fires_alone_then_join() {
        // Delays: leave at +min, join at +max.
        let mut p = pm();
        let mut bots = BotFill::with_rands(
            None,
            1,
            BotDifficulty::for_official_mode("easy"),
            false,
            seq(&[0.0, 0.999_999_999, 0.999_999_999]),
            seq(&[0.99]),
        );
        bots.set_churn_policy(Some(CHURN));
        reconcile(&mut p, &mut bots, 4);
        let mut out = Vec::new();
        let t0 = 0.0;
        bots.tick_churn(&mut p, rules(4), MAX, t0, 0, &mut out);
        bots.tick_churn(&mut p, rules(4), MAX, t0 + CHURN.min_delay_ms as f64, 0, &mut out);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, -1));
        bots.tick_churn(&mut p, rules(4), MAX, t0 + CHURN.max_delay_ms as f64, 0, &mut out);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (4, 0));
    }

    #[test]
    fn community_join_always_drops_a_bot() {
        let mut p = pm();
        let mut bots = fill(true, seq(&[0.99]));
        join(&mut p, &mut bots, "s1", 4);
        assert_eq!(bots.fill_count(), 3);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!(bots.fill_count(), 2);
    }

    #[test]
    fn authentic_join_without_mirror_keeps_count() {
        let (mut p, mut bots) = authentic(&[0.99]);
        join(&mut p, &mut bots, "s1", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, 0));
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, 1));
    }

    #[test]
    fn authentic_join_with_mirror_drops_a_bot() {
        let (mut p, mut bots) = authentic(&[0.0]);
        join(&mut p, &mut bots, "s1", 4);
        assert_eq!(bots.fill_count(), 3);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, 0));
    }

    #[test]
    fn authentic_leave_without_mirror_keeps_count() {
        let (mut p, mut bots) = authentic(&[0.99, 0.0, 0.99]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!(bots.fill_count(), 2);
        leave(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, -1));
    }

    #[test]
    fn authentic_leave_with_mirror_adds_a_bot() {
        let (mut p, mut bots) = authentic(&[0.0]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!(bots.fill_count(), 2);
        leave(&mut p, &mut bots, "s2", 4);
        assert_eq!(bots.fill_count(), 3);
    }

    #[test]
    fn authentic_join_at_plus_one_forces_one_leave() {
        let (mut p, mut bots) = authentic(&[0.99]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, 1));
        join(&mut p, &mut bots, "s3", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, 1));
    }

    #[test]
    fn authentic_leave_at_minus_one_forces_one_join() {
        let (mut p, mut bots) = authentic(&[0.99, 0.0, 0.0, 0.99, 0.99]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        join(&mut p, &mut bots, "s3", 4);
        assert_eq!(bots.fill_count(), 1);
        leave(&mut p, &mut bots, "s3", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (1, -1));
        leave(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, -1));
    }

    #[test]
    fn authentic_at_minus_one_does_not_voluntary_remove_on_join() {
        let (mut p, mut bots) = authentic(&[0.99, 0.0, 0.99, 0.0]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!(bots.fill_count(), 2);
        leave(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, -1));
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (2, 0));
    }

    #[test]
    fn authentic_at_plus_one_does_not_voluntary_add_on_leave() {
        let (mut p, mut bots) = authentic(&[0.99, 0.99, 0.0]);
        join(&mut p, &mut bots, "s1", 4);
        join(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, 1));
        leave(&mut p, &mut bots, "s2", 4);
        assert_eq!((bots.fill_count(), bots.churn_offset()), (3, 0));
    }

    #[test]
    fn a_batch_leave_steps_the_mirror_once_per_human() {
        // Same rolls as two single leaves: the count lands in the same place.
        let rolls = [0.99, 0.0, 0.0, 0.99, 0.99];
        let (mut p1, mut one_by_one) = authentic(&rolls);
        let (mut p2, mut batched) = authentic(&rolls);
        for (p, b) in [(&mut p1, &mut one_by_one), (&mut p2, &mut batched)] {
            join(p, b, "s1", 4);
            join(p, b, "s2", 4);
            join(p, b, "s3", 4);
        }
        leave(&mut p1, &mut one_by_one, "s3", 4);
        leave(&mut p1, &mut one_by_one, "s2", 4);
        p2.remove_player("s3");
        p2.remove_player("s2");
        batched.on_human_roster_change(&mut p2, rules(4), MAX, false, 2, 0, &mut Vec::new());
        assert_eq!(
            (batched.fill_count(), batched.churn_offset()),
            (one_by_one.fill_count(), one_by_one.churn_offset())
        );
    }

    #[test]
    fn admin_kick_is_not_refilled() {
        let mut p = pm();
        let mut bots = fill(true, seq(&[0.99]));
        add_human(&mut p, "s1");
        reconcile(&mut p, &mut bots, 4);
        let id = p.players.iter().find(|p| p.name == "bot2").unwrap().id.clone();
        assert!(bots.kick(&mut p, &id, &mut Vec::new()));
        reconcile(&mut p, &mut bots, 4);
        assert_eq!(bot_names(&p), ["bot", "bot1", "bot3"]);
        assert!(!bots.kick(&mut p, "s1", &mut Vec::new()), "humans are not kicked here");
    }

    // --- pool_test.ts ---

    fn identity(n: u32) -> PoolIdentity {
        PoolIdentity {
            id: format!("pool-{n}"),
            name: format!("Ada{n}"),
            account_id: Some(format!("pool_account_{n}")),
            equipment: None,
            skills: Some(PoolIdentitySkills {
                owned_abilities: owned_skills_for_level(3),
                skill_loadout: vec![None; 4],
            }),
            xp: Some(250),
            rank_id: Some("steel".into()),
            founder_badge: true,
            initial_ping_ms: Some(40),
            profile: "community".into(),
            profile_data: Some(encode_profile_data(br#"{"id":"community"}"#)),
        }
    }

    /// TS `harness`: min 2, empty server still fills.
    fn pool_harness() -> (PlayerManager, BotFill) {
        (pm(), fill(false, seq(&[0.99])))
    }

    fn put(p: &mut PlayerManager, bots: &mut BotFill, rows: Vec<PoolIdentity>) -> IdentityAccept {
        bots.put_pool_identities(p, rows, 0, &mut Vec::new())
    }

    #[test]
    fn pool_empty_queue_falls_back_to_bot_n() {
        let (mut p, mut bots) = pool_harness();
        reconcile(&mut p, &mut bots, 2);
        assert_eq!(bot_names(&p), ["bot1", "bot2"]);
        assert!(bots.take_events().is_empty());
    }

    #[test]
    fn pool_next_identity_is_taken_then_ping_is_host_driven() {
        let (mut p, mut bots) = pool_harness();
        let res = put(&mut p, &mut bots, vec![identity(1)]);
        assert_eq!(res.accepted, ["pool-1"]);
        assert!(res.dropped.is_empty());
        reconcile(&mut p, &mut bots, 1);
        let pawn = p.players.iter().find(|p| p.name == "Ada1").expect("pawn");
        assert_eq!(pawn.account_user_id.as_deref(), Some("pool_account_1"));
        assert!(pawn.pool_account && pawn.is_match_player());
        assert!(pawn.founder_badge);
        assert_eq!(pawn.xp, 250);
        assert_eq!(pawn.mms_rank_id.as_deref(), Some("steel"));
        assert_eq!(pawn.ping_ms, 40.0);
        assert_eq!(pawn.owned_abilities.as_deref(), Some(&owned_skills_for_level(3)[..]));
        let id = pawn.id.clone();
        let def = bots.defs.iter().find(|d| d.id == id).unwrap();
        assert_eq!((def.role, def.profile.as_str()), (BotRole::Pool, "community"));
        assert_eq!(def.profile_data, identity(1).profile_data);
        assert_eq!(
            bots.take_events(),
            [HostToDirector::PawnTook { identity_id: "pool-1".into(), pawn_id: id.clone() }]
        );
        assert_eq!(bots.pool_pawn_ids(), std::slice::from_ref(&id));

        bots.set_pawn_ping(&mut p, &id, 88.4);
        assert_eq!(p.get_player(&id).unwrap().ping_ms, 88.0);
        bots.set_pawn_ping(&mut p, &id, 1e9);
        assert_eq!(p.get_player(&id).unwrap().ping_ms, 9999.0);

        // A human joins and the target drops to 0: the pawn leaves as churn.
        add_human(&mut p, "h");
        reconcile(&mut p, &mut bots, 1);
        assert_eq!(
            bots.take_events(),
            [HostToDirector::PawnRemoved {
                identity_id: "pool-1".into(),
                pawn_id: id,
                reason: PawnRemoveReason::Churn,
            }]
        );
    }

    #[test]
    fn pool_ping_ignores_fill_bots() {
        let (mut p, mut bots) = pool_harness();
        reconcile(&mut p, &mut bots, 1);
        let id = p.players[0].id.clone();
        bots.set_pawn_ping(&mut p, &id, 80.0);
        assert_eq!(p.players[0].ping_ms, 0.0);
    }

    #[test]
    fn pool_taken_and_duplicate_names_are_dropped() {
        let (mut p, mut bots) = pool_harness();
        p.add_player("human".into(), "Ada1".into(), Team::A, EntityRole::Human, 0).unwrap();
        let mut dup = identity(2);
        dup.name = "ada1".into();
        let mut bea = identity(3);
        bea.name = "Bea".into();
        let res = put(&mut p, &mut bots, vec![identity(1), dup, bea]);
        assert_eq!(res.accepted, ["pool-3"]);
        assert_eq!(
            res.dropped,
            [("pool-1".into(), IdentityDropReason::NameTaken), ("pool-2".into(), IdentityDropReason::NameTaken)]
        );
        // The put reply carries the drops, so no separate event is sent.
        assert!(bots.take_events().is_empty());
    }

    #[test]
    fn pool_missing_profile_data_is_still_queued() {
        let (mut p, mut bots) = pool_harness();
        let mut row = identity(1);
        row.profile_data = None;
        assert_eq!(put(&mut p, &mut bots, vec![row]).accepted, ["pool-1"]);
    }

    #[test]
    fn pool_repeat_put_is_accepted_once_and_cap_drops_the_rest() {
        let (mut p, mut bots) = pool_harness();
        bots.set_pool_cap(2);
        let res = put(&mut p, &mut bots, vec![identity(1), identity(1), identity(2), identity(3)]);
        assert_eq!(res.accepted, ["pool-1", "pool-1", "pool-2"]);
        assert_eq!(res.dropped, [("pool-3".into(), IdentityDropReason::PoolFull)]);
        bots.set_pool_cap(1);
        assert_eq!(
            bots.take_events(),
            [HostToDirector::IdentityDropped { identity_id: "pool-2".into(), reason: IdentityDropReason::PoolFull }]
        );
        // On a pawn, the same id is accepted without a second copy.
        reconcile(&mut p, &mut bots, 1);
        bots.take_events();
        assert_eq!(put(&mut p, &mut bots, vec![identity(1)]).accepted, ["pool-1"]);
        reconcile(&mut p, &mut bots, 2);
        assert_eq!(bot_names(&p), ["Ada1", "bot2"]);
    }

    #[test]
    fn pool_queued_name_a_human_takes_is_dropped_at_the_next_fill() {
        let (mut p, mut bots) = pool_harness();
        put(&mut p, &mut bots, vec![identity(1)]);
        add_human(&mut p, "Ada1");
        reconcile(&mut p, &mut bots, 2);
        assert_eq!(
            bots.take_events(),
            [HostToDirector::IdentityDropped { identity_id: "pool-1".into(), reason: IdentityDropReason::NameTaken }]
        );
        assert_eq!(bot_names(&p), ["bot1"]);
    }

    #[test]
    fn pool_boot_fill_is_swapped_while_empty() {
        let (mut p, mut bots) = pool_harness();
        reconcile(&mut p, &mut bots, 4);
        let teams = |p: &PlayerManager| room_rules::team_counts(p);
        let before = teams(&p);
        assert_eq!(bot_names(&p), ["bot1", "bot2", "bot3", "bot4"]);
        put(&mut p, &mut bots, (1..=3).map(identity).collect());
        let names = bot_names(&p);
        assert_eq!(names.len(), 4);
        assert_eq!(names.iter().filter(|n| n.starts_with("Ada")).count(), 3);
        assert_eq!(teams(&p), before);
        let took = bots.take_events().iter().filter(|e| matches!(e, HostToDirector::PawnTook { .. })).count();
        assert_eq!(took, 3);
    }

    #[test]
    fn pool_bot_n_is_not_swapped_while_a_human_is_on() {
        let (mut p, mut bots) = pool_harness();
        add_human(&mut p, "Hu");
        reconcile(&mut p, &mut bots, 4);
        put(&mut p, &mut bots, vec![identity(1)]);
        assert!(!bot_names(&p).contains(&"Ada1".to_owned()));
    }

    #[test]
    fn pool_pawns_with_accounts_are_not_moved_by_bot_rebalance() {
        let (mut p, mut bots) = pool_harness();
        put(&mut p, &mut bots, (1..=2).map(identity).collect());
        reconcile(&mut p, &mut bots, 2);
        // Both pawns onto A: rebalance may only move fill bots, and there are none.
        for pl in p.players.iter_mut() {
            pl.team = Team::A;
        }
        p.add_player("h".into(), "h".into(), Team::A, EntityRole::Human, 0).unwrap();
        room_rules::rebalance_bot_teams(&mut p, 0, &mut Vec::new());
        assert!(p.players.iter().all(|pl| pl.team == Team::A));
    }

    // --- poolMapVotes_test.ts ---

    const SHARE: VoteSeedPolicy = VoteSeedPolicy { min_share: 0.2, max_share: 0.8 };

    #[test]
    fn vote_count_bounds_match_ts() {
        let mut zero = || 0.0;
        let mut high = || 0.99;
        assert_eq!(pool_map_vote_count(0, SHARE, &mut zero), 0);
        assert_eq!(pool_map_vote_count(1, SHARE, &mut zero), 0);
        assert_eq!(pool_map_vote_count(1, SHARE, &mut high), 1);
        assert_eq!(pool_map_vote_count(5, SHARE, &mut zero), 1);
        assert_eq!(pool_map_vote_count(5, SHARE, &mut high), 4);
        assert_eq!(pool_map_vote_count(10, SHARE, &mut zero), 2);
        assert_eq!(pool_map_vote_count(10, SHARE, &mut high), 8);
        let mut r = mulberry32(9);
        for n in 2..=20usize {
            let (lo, hi) = ((n as f64 * 0.2).ceil() as usize, (n as f64 * 0.8).floor() as usize);
            for _ in 0..50 {
                let c = pool_map_vote_count(n, SHARE, &mut r);
                assert!((lo..=hi).contains(&c), "n={n} got {c}");
            }
        }
    }

    #[test]
    fn seeded_votes_use_listed_pawns_and_maps() {
        let maps: Vec<String> = ["Alpha", "Bravo", "Charlie"].map(String::from).to_vec();
        let ids: Vec<String> = ["s1", "s2", "s3", "s4", "s5"].map(String::from).to_vec();
        assert!(seed_pool_map_votes(&[], &maps, SHARE, &mut || 0.0).is_empty());
        assert!(seed_pool_map_votes(&ids, &[], SHARE, &mut || 0.0).is_empty());
        let one = seed_pool_map_votes(&ids, &maps, SHARE, &mut || 0.0);
        assert_eq!(one.len(), 1);
        let four = seed_pool_map_votes(&ids, &maps[..2], SHARE, &mut || 0.99);
        assert_eq!(four.len(), 4);
        for (id, map) in one.iter().chain(&four) {
            assert!(ids.contains(id) && maps.contains(map));
        }
        let distinct: HashSet<&String> = four.iter().map(|(id, _)| id).collect();
        assert_eq!(distinct.len(), 4);
    }

    #[test]
    fn only_pool_pawns_vote_and_only_with_a_policy() {
        let (mut p, mut bots) = pool_harness();
        put(&mut p, &mut bots, vec![identity(1)]);
        reconcile(&mut p, &mut bots, 3);
        let maps = vec!["Courtyard".to_owned()];
        assert!(bots.seed_map_votes(&maps).is_empty());
        bots.set_vote_seed_policy(Some(VoteSeedPolicy { min_share: 1.0, max_share: 1.0 }));
        let votes = bots.seed_map_votes(&maps);
        assert_eq!(votes.len(), 1);
        assert_eq!(p.get_player(&votes[0].0).unwrap().name, "Ada1");
    }
}
