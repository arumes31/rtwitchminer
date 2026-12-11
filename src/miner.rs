//! Orchestration, ported from upstream TwitchChannelPointsMiner.py and the logic half of Twitch.py.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rand::RngExt;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::sleep;
use tracing::{debug, error, info, warn};

use crate::analytics::Analytics;
use crate::bet::{Bet, millify};
use crate::config::{ChatPresence, Config, Event, Priority};
use crate::drops::{Campaign, Drop};
use crate::notify::Notifier;
use crate::streamer::{CommunityGoal, Streamer};
use crate::twitch::{Twitch, hex_token, ops};

pub struct Prediction {
    pub streamer: usize,
    pub title: String,
    pub status: String,
    pub bet: Bet,
    pub bet_confirmed: bool,
    /// Set before the bet request goes out, so a fast resolution does not forget the bet.
    pub bet_submitted: bool,
}

pub struct Miner {
    pub cfg: Config,
    pub tw: Twitch,
    pub streamers: Vec<Mutex<Streamer>>,
    pub predictions: Mutex<HashMap<String, Prediction>>,
    pub analytics: Option<Arc<Analytics>>,
    pub notify: Arc<Notifier>,
    chat: UnboundedSender<crate::chat::Cmd>,
    /// Streamers whose chat we are in.
    in_chat: Mutex<HashSet<usize>>,
    /// channel id -> index; ids never change after startup.
    by_channel: HashMap<String, usize>,
}

pub async fn jitter(min: f64, max: f64) {
    let s = rand::rng().random_range(min..max);
    sleep(Duration::from_secs_f64(s)).await;
}

/// What the watch priority needs to know about one online streamer.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub index: usize,
    pub points: i64,
    pub wants_streak: bool,
    pub drops: bool,
    pub multiplier: f64,
}

/// Twitch counts at most two channels at once; pick them by priority. `cands` is in config order.
pub fn pick_watching(priority: &[Priority], cands: &[Candidate]) -> Vec<usize> {
    const MAX: usize = 2;
    let mut out: Vec<usize> = Vec::new();
    let add = |out: &mut Vec<usize>, i: usize| {
        if out.len() < MAX && !out.contains(&i) {
            out.push(i);
        }
    };
    for p in priority {
        if out.len() >= MAX {
            break;
        }
        let mut list: Vec<Candidate> = match p {
            Priority::Order => cands.to_vec(),
            Priority::PointsAscending | Priority::PointsDescending => {
                let mut v = cands.to_vec();
                v.sort_by_key(|c| c.points);
                if *p == Priority::PointsDescending {
                    v.reverse();
                }
                v
            }
            Priority::Streak => cands.iter().filter(|c| c.wants_streak).copied().collect(),
            Priority::Drops => cands.iter().filter(|c| c.drops).copied().collect(),
            Priority::Subscribed => {
                let mut v: Vec<Candidate> = cands
                    .iter()
                    .filter(|c| c.multiplier > 0.0)
                    .copied()
                    .collect();
                v.sort_by(|a, b| b.multiplier.total_cmp(&a.multiplier));
                v
            }
        };
        for c in list.drain(..) {
            add(&mut out, c.index);
        }
    }
    out
}

impl Miner {
    pub fn new(
        cfg: Config,
        tw: Twitch,
        streamers: Vec<Streamer>,
        analytics: Option<Arc<Analytics>>,
    ) -> Arc<Self> {
        let notify = Arc::new(Notifier::new(&cfg));
        let mention = if cfg.disable_at_in_nickname {
            tw.login.clone()
        } else {
            format!("@{}", tw.login)
        };
        let chat = crate::chat::start(tw.login.clone(), tw.token.clone(), mention, notify.clone());
        let by_channel = streamers
            .iter()
            .enumerate()
            .map(|(i, s)| (s.channel_id.clone(), i))
            .collect();
        Arc::new(Self {
            cfg,
            tw,
            streamers: streamers.into_iter().map(Mutex::new).collect(),
            predictions: Mutex::new(HashMap::new()),
            analytics,
            notify,
            chat,
            in_chat: Mutex::new(HashSet::new()),
            by_channel,
        })
    }

    pub fn s(&self, i: usize) -> MutexGuard<'_, Streamer> {
        self.streamers[i].lock().unwrap()
    }

    pub fn index_of(&self, channel_id: &str) -> Option<usize> {
        self.by_channel.get(channel_id).copied()
    }

    pub fn event(&self, e: Event, msg: &str) {
        self.notify.event(e, msg);
    }

    // ---------- online state ----------

    /// Refreshes stream info and the online state. A refresh that raced with an online/offline
    /// change (for example a PubSub stream-down) is dropped.
    pub async fn check_streamer_online(&self, i: usize) {
        let (login, channel_id, online, required, drops, rev, recent_offline) = {
            let s = self.s(i);
            (
                s.login.clone(),
                s.channel_id.clone(),
                s.is_online,
                s.stream.update_required(),
                s.settings.claim_drops,
                s.state_rev,
                s.offline_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(60)),
            )
        };
        if recent_offline || (online && !required) {
            return;
        }
        let info = match self.fetch_stream(&login, &channel_id, drops).await {
            Ok(info) => info,
            Err(e) => return debug!("{e:#}"),
        };
        let changed = {
            let mut s = self.s(i);
            if s.state_rev != rev {
                return;
            }
            match &info {
                Some((user, campaign_ids)) => {
                    s.stream
                        .update(user, &self.tw.user_id, &channel_id, &login, drops);
                    s.stream.campaign_ids = campaign_ids.clone();
                    s.set_online()
                }
                None => s.set_offline(),
            }
        };
        if changed {
            self.announce_state(i);
        }
    }

    /// Ok(Some(user, campaign ids)) when live, Ok(None) when offline, Err on request failure.
    async fn fetch_stream(
        &self,
        login: &str,
        channel_id: &str,
        drops: bool,
    ) -> anyhow::Result<Option<(Value, Vec<String>)>> {
        let r = self
            .tw
            .gql(ops::STREAM_INFO, json!({"channel": login}))
            .await;
        let user = &r["data"]["user"];
        if !user.is_object() {
            anyhow::bail!("invalid stream info for {login}");
        }
        if user["stream"].is_null() {
            return Ok(None);
        }
        let campaign_ids = if drops && user["broadcastSettings"]["game"]["id"].is_string() {
            let r = self
                .tw
                .gql(ops::AVAILABLE_DROPS, json!({"channelID": channel_id}))
                .await;
            r["data"]["channel"]["viewerDropCampaigns"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c["id"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(Some((user.clone(), campaign_ids)))
    }

    pub fn set_offline(&self, i: usize) {
        let changed = self.s(i).set_offline();
        if changed {
            self.announce_state(i);
        }
    }

    fn announce_state(&self, i: usize) {
        let (online, desc) = {
            let s = self.s(i);
            (s.is_online, s.to_string())
        };
        if online {
            self.event(Event::StreamerOnline, &format!("{desc} is Online!"));
        } else {
            self.event(Event::StreamerOffline, &format!("{desc} is Offline!"));
        }
        self.toggle_chat(i);
    }

    pub fn toggle_chat(&self, i: usize) {
        let (presence, online, login) = {
            let s = self.s(i);
            (s.settings.chat, s.is_online, s.login.clone())
        };
        let join = match presence {
            ChatPresence::Always => true,
            ChatPresence::Never => false,
            ChatPresence::Online => online,
            ChatPresence::Offline => !online,
        };
        let mut in_chat = self.in_chat.lock().unwrap();
        if join && in_chat.insert(i) {
            info!("Join IRC Chat: {login}");
            let _ = self.chat.send(crate::chat::Cmd::Join(login));
        } else if !join && in_chat.remove(&i) {
            info!("Leave IRC Chat: {login}");
            let _ = self.chat.send(crate::chat::Cmd::Part(login));
        }
    }

    // ---------- points ----------

    pub async fn load_channel_points_context(&self, i: usize) {
        let (login, goals_enabled, points_rev) = {
            let s = self.s(i);
            (s.login.clone(), s.settings.community_goals, s.points_rev)
        };
        let r = self
            .tw
            .gql(ops::CHANNEL_POINTS_CONTEXT, json!({"channelLogin": login}))
            .await;
        let channel = &r["data"]["community"]["channel"];
        let cp = &channel["self"]["communityPoints"];
        let Some(balance) = cp["balance"].as_i64() else {
            warn!("Invalid response from load_channel_points_context for {login}");
            return;
        };
        let claim = cp["availableClaim"]["id"].as_str().map(String::from);
        {
            let mut s = self.s(i);
            // a PubSub balance that arrived during the request is newer
            if s.points_rev == points_rev {
                s.channel_points = balance;
            }
            s.start_points.get_or_insert(balance);
            s.multipliers = cp["activeMultipliers"]
                .as_array()
                .map(|a| a.iter().filter_map(|m| m["factor"].as_f64()).collect())
                .unwrap_or_default();
            if goals_enabled {
                s.community_goals = channel["communityPointsSettings"]["goals"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(CommunityGoal::from_gql)
                            .map(|g| (g.id.clone(), g))
                            .collect()
                    })
                    .unwrap_or_default();
            }
        }
        if let Some(id) = claim {
            self.claim_bonus(i, &id).await;
        }
        if goals_enabled {
            self.contribute_to_community_goals(i).await;
        }
    }

    pub async fn claim_bonus(&self, i: usize, claim_id: &str) {
        let (desc, channel_id) = {
            let s = self.s(i);
            (s.to_string(), s.channel_id.clone())
        };
        if !self.cfg.logger.less {
            self.event(
                Event::BonusClaim,
                &format!("Claiming the bonus for {desc}!"),
            );
        }
        self.tw
            .gql(
                ops::CLAIM_COMMUNITY_POINTS,
                json!({"input": {"channelID": channel_id, "claimID": claim_id}}),
            )
            .await;
    }

    pub async fn claim_moment(&self, i: usize, moment_id: &str) {
        if !self.cfg.logger.less {
            let desc = self.s(i).to_string();
            self.event(
                Event::MomentClaim,
                &format!("Claiming the moment for {desc}!"),
            );
        }
        self.tw
            .gql(ops::CLAIM_MOMENT, json!({"input": {"momentID": moment_id}}))
            .await;
    }

    pub async fn join_raid(&self, i: usize, raid_id: &str, target: &str) {
        let desc = {
            let mut s = self.s(i);
            if s.raid_id.as_deref() == Some(raid_id) {
                return;
            }
            s.raid_id = Some(raid_id.to_string());
            s.to_string()
        };
        self.tw
            .gql(ops::JOIN_RAID, json!({"input": {"raidID": raid_id}}))
            .await;
        self.event(
            Event::JoinRaid,
            &format!("Joining raid from {desc} to {target}!"),
        );
    }

    pub async fn contribute_to_community_goals(&self, i: usize) {
        let (login, channel_id, any_open) = {
            let s = self.s(i);
            (
                s.login.clone(),
                s.channel_id.clone(),
                s.community_goals
                    .values()
                    .any(|g| g.status == "STARTED" && g.is_in_stock),
            )
        };
        if !any_open {
            return;
        }
        let r = self
            .tw
            .gql(
                ops::USER_POINTS_CONTRIBUTION,
                json!({"channelLogin": login}),
            )
            .await;
        let contributions =
            r["data"]["user"]["channel"]["self"]["communityPoints"]["goalContributions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
        for c in contributions {
            let goal_id = c["goal"]["id"].as_str().unwrap_or_default().to_string();
            let done = c["userPointsContributedThisStream"].as_i64().unwrap_or(0);
            let (title, amount) = {
                let s = self.s(i);
                let Some(g) = s.community_goals.get(&goal_id) else {
                    error!("Unable to find context data for community goal {goal_id}");
                    continue;
                };
                (
                    g.title.clone(),
                    g.amount_left()
                        .min(g.per_stream_user_maximum_contribution - done)
                        .min(s.channel_points),
                )
            };
            if amount <= 0 {
                continue;
            }
            let r = self
                .tw
                .gql(
                    ops::CONTRIBUTE_GOAL,
                    json!({"input": {"amount": amount, "channelID": channel_id, "goalID": goal_id, "transactionID": hex_token(16)}}),
                )
                .await;
            let result = &r["data"]["contributeCommunityPointsCommunityGoal"];
            let err = &result["error"];
            if result.is_object() && err.is_null() && r["errors"].is_null() {
                info!("Contributed {amount} channel points to community goal '{title}'");
                let mut s = self.s(i);
                s.channel_points -= amount;
                s.points_rev += 1;
            } else {
                error!(
                    "Unable to contribute channel points to community goal '{title}', reason '{err}'"
                );
            }
        }
    }

    // ---------- predictions ----------

    pub async fn make_prediction(&self, event_id: String) {
        let Some(i) = self
            .predictions
            .lock()
            .unwrap()
            .get(&event_id)
            .map(|p| p.streamer)
        else {
            return;
        };
        let (balance, minimum) = {
            let s = self.s(i);
            (s.channel_points, s.settings.bet.minimum_points)
        };
        // the balance may have dropped since the bet was scheduled
        if balance <= minimum {
            self.event(
                Event::BetFilters,
                &format!(
                    "Only {balance} channel points left and the minimum for bet is: {minimum}"
                ),
            );
            return;
        }
        let (status, label, decision, skip, filter) = {
            let mut preds = self.predictions.lock().unwrap();
            let Some(p) = preds.get_mut(&event_id) else {
                return;
            };
            let decision = p.bet.calculate(balance);
            (
                p.status.clone(),
                format!("{} - {}", self.s(i).login, p.title),
                decision,
                p.bet.skip(),
                p.bet.settings.filter_condition,
            )
        };
        self.event(
            Event::BetGeneral,
            &format!("Going to complete bet for {label}"),
        );
        if status != "ACTIVE" {
            self.event(
                Event::BetFailed,
                &format!("Oh no! The event is not active anymore! Current status: {status}"),
            );
            return;
        }
        if skip.0 {
            self.event(
                Event::BetFilters,
                &format!("Skip betting for the event {label}"),
            );
            self.event(
                Event::BetFilters,
                &format!("Skip settings {filter:?}, current value is: {}", skip.1),
            );
            return;
        }
        let Some(d) = decision else { return };
        if d.amount < 10 {
            self.event(
                Event::BetGeneral,
                &format!(
                    "Bet won't be placed as the amount {} is less than the minimum required 10",
                    millify(d.amount)
                ),
            );
            return;
        }
        let outcome = self
            .predictions
            .lock()
            .unwrap()
            .get(&event_id)
            .map(|p| p.bet.outcomes[d.choice].to_string())
            .unwrap_or_default();
        self.event(
            Event::BetGeneral,
            &format!("Place {} channel points on: {outcome}", millify(d.amount)),
        );
        if let Some(p) = self.predictions.lock().unwrap().get_mut(&event_id) {
            p.bet_submitted = true;
        }
        let r = self
            .tw
            .gql(
                ops::MAKE_PREDICTION,
                json!({"input": {"eventID": event_id, "outcomeID": d.id, "points": d.amount, "transactionID": hex_token(16)}}),
            )
            .await;
        let code = r["data"]["makePrediction"]["error"]["code"].as_str();
        if code.is_some() || r.is_null() {
            // not placed: let the resolution forget it
            if let Some(p) = self.predictions.lock().unwrap().get_mut(&event_id) {
                p.bet_submitted = false;
            }
        }
        if let Some(code) = code {
            self.event(
                Event::BetFailed,
                &format!("Failed to place bet, error: {code}"),
            );
        }
    }

    // ---------- watching ----------

    pub async fn minute_watcher(self: Arc<Self>) {
        loop {
            let online: Vec<usize> = (0..self.streamers.len())
                .filter(|&i| {
                    let s = self.s(i);
                    s.is_online
                        && s.online_at
                            .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
                })
                .collect();
            for &i in &online {
                // online but not refreshed for 10 minutes: re-check
                if self.s(i).stream.update_elapsed_secs() > 600 {
                    self.check_streamer_online(i).await;
                }
            }
            let cands: Vec<Candidate> = online
                .iter()
                .filter(|&&i| self.s(i).is_online) // the refresh above may have taken some offline
                .map(|&i| {
                    let s = self.s(i);
                    Candidate {
                        index: i,
                        points: s.channel_points,
                        wants_streak: s.wants_streak(),
                        drops: s.drops_condition(),
                        multiplier: s.total_multiplier(),
                    }
                })
                .collect();
            let watching = pick_watching(&self.cfg.priority, &cands);
            for c in &cands {
                if !watching.contains(&c.index) {
                    self.s(c.index).stream.pause_watch();
                }
            }
            if watching.is_empty() {
                sleep(Duration::from_secs(20)).await;
                continue;
            }
            for &i in &watching {
                let next = Instant::now() + Duration::from_secs(20) / watching.len() as u32;
                let (login, payload) = {
                    let s = self.s(i);
                    // an earlier send may have yielded to a stream-down
                    (
                        s.login.clone(),
                        s.stream.payload.clone().filter(|_| s.is_online),
                    )
                };
                if let Some(payload) = payload {
                    let ok = match self.tw.send_minute_watched(&login, &payload).await {
                        Ok(ok) => ok,
                        Err(e) => {
                            error!("Error while trying to send minute watched: {e:#}");
                            false
                        }
                    };
                    if ok {
                        self.after_minute_watched(i);
                    } else {
                        debug!("minute watched for {login} not accepted");
                        self.s(i).stream.pause_watch();
                    }
                }
                tokio::time::sleep_until(next.into()).await;
            }
        }
    }

    fn after_minute_watched(&self, i: usize) {
        let mut s = self.s(i);
        s.stream.update_minute_watched();
        let header = format!("{} is streaming {}", *s, s.stream);
        let mut messages = Vec::new();
        for c in &mut s.stream.campaigns {
            let campaign = c.to_string();
            for d in &mut c.drops {
                // report each step once; the next campaign sync sets the flag again on progress
                if d.has_preconditions_met != Some(false) && std::mem::take(&mut d.is_printable) {
                    messages.push(format!(
                        "{header}\nCampaign: {campaign}\nDrop: {d}\n{}",
                        d.progress_bar()
                    ));
                }
            }
        }
        drop(s);
        for m in messages {
            for line in m.lines() {
                info!(event = Event::DropStatus.name(), "{line}");
            }
            self.notify.send(Event::DropStatus, &m);
        }
    }

    // ---------- drops ----------

    async fn inventory(&self) -> Value {
        let r = self
            .tw
            .gql(ops::INVENTORY, json!({"fetchRewardCampaigns": true}))
            .await;
        r["data"]["currentUser"]["inventory"].clone()
    }

    async fn claim_drop(&self, d: &Drop) -> bool {
        self.event(Event::DropClaim, &format!("Claim {d}"));
        let Some(id) = &d.drop_instance_id else {
            return false;
        };
        let r = self
            .tw
            .gql(ops::CLAIM_DROP, json!({"input": {"dropInstanceID": id}}))
            .await;
        matches!(
            r["data"]["claimDropRewards"]["status"].as_str(),
            Some("ELIGIBLE_FOR_ALL" | "DROP_INSTANCE_ALREADY_CLAIMED")
        )
    }

    pub async fn claim_all_drops_from_inventory(&self) {
        let inv = self.inventory().await;
        for c in inv["dropCampaignsInProgress"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for dj in c["timeBasedDrops"].as_array().into_iter().flatten() {
                let mut d = Drop::from_json(dj);
                d.update(&dj["self"]);
                if d.is_claimable {
                    d.is_claimed = self.claim_drop(&d).await;
                    jitter(5.0, 10.0).await;
                }
            }
        }
    }

    async fn active_campaigns(&self) -> Vec<Campaign> {
        let r = self
            .tw
            .gql(ops::DROPS_DASHBOARD, json!({"fetchRewardCampaigns": true}))
            .await;
        let ids: Vec<String> = r["data"]["currentUser"]["dropCampaigns"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| c["status"] == "ACTIVE")
                    .filter_map(|c| c["id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        for chunk in ids.chunks(20) {
            let batch: Vec<Value> = chunk
                .iter()
                .map(|id| {
                    crate::twitch::op_body(
                        ops::DROP_CAMPAIGN_DETAILS,
                        json!({"dropID": id, "channelLogin": self.tw.user_id}),
                    )
                })
                .collect();
            let r = self.tw.gql_raw(&Value::Array(batch)).await;
            for item in r.as_array().into_iter().flatten() {
                let dc = &item["data"]["user"]["dropCampaign"];
                if dc.is_object() {
                    let mut c = Campaign::from_json(dc);
                    if c.dt_match {
                        c.clear_drops();
                        if !c.drops.is_empty() {
                            out.push(c);
                        }
                    }
                }
            }
        }
        out
    }

    pub async fn sync_campaigns(self: Arc<Self>) {
        let mut last_full: Option<Instant> = None;
        let mut campaigns: Vec<Campaign> = Vec::new();
        loop {
            if last_full.is_none_or(|t| t.elapsed() > Duration::from_secs(15 * 60)) {
                last_full = Some(Instant::now());
                self.claim_all_drops_from_inventory().await;
                campaigns = self.active_campaigns().await;
            }
            // sync progress from the inventory and claim what is ready
            let inv = self.inventory().await;
            let progress: Vec<Value> = inv["dropCampaignsInProgress"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for c in &mut campaigns {
                c.clear_drops();
                // only progress seen in this sync is news
                c.drops.iter_mut().for_each(|d| d.is_printable = false);
                if let Some(p) = progress.iter().find(|p| p["id"] == c.id.as_str()) {
                    for dj in p["timeBasedDrops"].as_array().into_iter().flatten() {
                        if let Some(d) = c.drops.iter_mut().find(|d| dj["id"] == d.id.as_str()) {
                            d.update(&dj["self"]);
                            if d.is_claimable {
                                let snapshot = d.clone();
                                d.is_claimed = self.claim_drop(&snapshot).await;
                            }
                        }
                    }
                    c.clear_drops();
                }
            }
            for i in 0..self.streamers.len() {
                let mut s = self.s(i);
                if s.drops_condition() {
                    let game_id = s.stream.game_id().map(String::from);
                    let ids = s.stream.campaign_ids.clone();
                    // a step not yet reported by the watch loop stays pending across syncs
                    let unreported: Vec<String> = s
                        .stream
                        .campaigns
                        .iter()
                        .flat_map(|c| c.drops.iter().filter(|d| d.is_printable))
                        .map(|d| d.id.clone())
                        .collect();
                    // match by game id: the campaign and stream game objects carry different fields
                    s.stream.campaigns = campaigns
                        .iter()
                        .filter(|c| {
                            !c.drops.is_empty()
                                && c.game["id"].as_str() == game_id.as_deref()
                                && ids.contains(&c.id)
                        })
                        .cloned()
                        .collect();
                    for d in s
                        .stream
                        .campaigns
                        .iter_mut()
                        .flat_map(|c| c.drops.iter_mut())
                    {
                        d.is_printable |= unreported.contains(&d.id);
                    }
                }
            }
            sleep(Duration::from_secs(60)).await;
        }
    }

    pub async fn refresh_context(self: Arc<Self>) {
        loop {
            sleep(Duration::from_secs(30 * 60)).await;
            for i in 0..self.streamers.len() {
                if self.s(i).is_online {
                    self.load_channel_points_context(i).await;
                }
            }
        }
    }

    pub fn report(&self, started: Instant) {
        info!("Duration {}m", started.elapsed().as_secs() / 60);
        for m in &self.streamers {
            let s = m.lock().unwrap();
            if s.history.is_empty() {
                continue;
            }
            info!(
                "{s}, Total Points Gained: {}",
                millify(s.channel_points - s.start_points.unwrap_or(s.channel_points))
            );
            for h in s.print_history().split("; ") {
                info!("    {h}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(index: usize, points: i64, wants_streak: bool, drops: bool, multiplier: f64) -> Candidate {
        Candidate {
            index,
            points,
            wants_streak,
            drops,
            multiplier,
        }
    }

    #[test]
    fn priority_selection() {
        let cands = [
            c(0, 500, false, false, 0.0),
            c(1, 100, true, false, 0.0),
            c(2, 900, false, true, 0.0),
            c(3, 50, true, true, 2.0),
        ];
        let p = [Priority::Streak, Priority::Drops, Priority::Order];
        assert_eq!(pick_watching(&p, &cands), vec![1, 3]);
        assert_eq!(
            pick_watching(&[Priority::Drops, Priority::Order], &cands),
            vec![2, 3]
        );
        assert_eq!(pick_watching(&[Priority::Order], &cands), vec![0, 1]);
        assert_eq!(
            pick_watching(&[Priority::PointsDescending], &cands),
            vec![2, 0]
        );
        assert_eq!(
            pick_watching(&[Priority::PointsAscending], &cands),
            vec![3, 1]
        );
        assert_eq!(
            pick_watching(&[Priority::Subscribed, Priority::Order], &cands),
            vec![3, 0]
        );
        assert_eq!(pick_watching(&p, &cands[..1]), vec![0]);
        assert!(pick_watching(&p, &[]).is_empty());
    }
}
