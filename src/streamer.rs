//! Per-channel state, ported from upstream Streamer.py / Stream.py.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use base64::Engine;
use serde_json::{Value, json};

use crate::bet::millify;
use crate::config::{DelayMode, StreamerSettings};
use crate::drops::Campaign;

#[derive(Debug, Clone)]
pub struct CommunityGoal {
    pub id: String,
    pub title: String,
    pub is_in_stock: bool,
    pub points_contributed: i64,
    pub amount_needed: i64,
    pub per_stream_user_maximum_contribution: i64,
    pub status: String,
}

impl CommunityGoal {
    pub fn from_gql(g: &Value) -> Self {
        Self {
            id: g["id"].as_str().unwrap_or_default().into(),
            title: g["title"].as_str().unwrap_or_default().into(),
            is_in_stock: g["isInStock"].as_bool().unwrap_or(false),
            points_contributed: g["pointsContributed"].as_i64().unwrap_or(0),
            amount_needed: g["amountNeeded"].as_i64().unwrap_or(0),
            per_stream_user_maximum_contribution: g["perStreamUserMaximumContribution"]
                .as_i64()
                .unwrap_or(0),
            status: g["status"].as_str().unwrap_or_default().into(),
        }
    }

    pub fn from_pubsub(g: &Value) -> Self {
        Self {
            id: g["id"].as_str().unwrap_or_default().into(),
            title: g["title"].as_str().unwrap_or_default().into(),
            is_in_stock: g["is_in_stock"].as_bool().unwrap_or(false),
            points_contributed: g["points_contributed"].as_i64().unwrap_or(0),
            amount_needed: g["goal_amount"].as_i64().unwrap_or(0),
            per_stream_user_maximum_contribution: g["per_stream_maximum_user_contribution"]
                .as_i64()
                .unwrap_or(0),
            status: g["status"].as_str().unwrap_or_default().into(),
        }
    }

    pub fn amount_left(&self) -> i64 {
        self.amount_needed - self.points_contributed
    }
}

#[derive(Debug, Default)]
pub struct Stream {
    pub broadcast_id: String,
    pub title: String,
    pub game: Value,
    pub campaigns: Vec<Campaign>,
    pub campaign_ids: Vec<String>,
    /// base64 minute-watched payload for the spade endpoint.
    pub payload: Option<String>,
    pub watch_streak_missing: bool,
    pub minute_watched: f64,
    minute_watched_at: Option<Instant>,
    last_update: Option<Instant>,
}

impl Stream {
    pub fn game_name(&self) -> Option<&str> {
        self.game["name"].as_str()
    }
    pub fn game_id(&self) -> Option<&str> {
        self.game["id"].as_str()
    }

    pub fn update_required(&self) -> bool {
        self.last_update
            .is_none_or(|t| t.elapsed().as_secs() >= 120)
    }

    pub fn update_elapsed_secs(&self) -> u64 {
        self.last_update.map_or(0, |t| t.elapsed().as_secs())
    }

    pub fn update(
        &mut self,
        info: &Value,
        user_id: &str,
        channel_id: &str,
        login: &str,
        include_game: bool,
    ) {
        self.broadcast_id = info["stream"]["id"].as_str().unwrap_or_default().into();
        self.title = info["broadcastSettings"]["title"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .into();
        self.game = info["broadcastSettings"]["game"].clone();
        self.last_update = Some(Instant::now());

        let mut props = json!({
            "channel_id": channel_id,
            "broadcast_id": self.broadcast_id,
            "player": "site",
            "user_id": user_id,
            "live": true,
            "channel": login,
        });
        if include_game && let (Some(name), Some(id)) = (self.game_name(), self.game_id()) {
            props["game"] = json!(name);
            props["game_id"] = json!(id);
        }
        let body = json!([{"event": "minute-watched", "properties": props}]).to_string();
        self.payload = Some(base64::engine::general_purpose::STANDARD.encode(body));
    }

    pub fn init_watch_streak(&mut self) {
        self.watch_streak_missing = true;
        self.minute_watched = 0.0;
        self.minute_watched_at = None;
    }

    /// Watch time only accrues between accepted submissions; a failure or deselection breaks the run.
    pub fn pause_watch(&mut self) {
        self.minute_watched_at = None;
    }

    pub fn update_minute_watched(&mut self) {
        if let Some(t) = self.minute_watched_at {
            self.minute_watched += t.elapsed().as_secs_f64() / 60.0;
        }
        self.minute_watched_at = Some(Instant::now());
    }
}

impl std::fmt::Display for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({})",
            self.title,
            self.game["displayName"].as_str().unwrap_or("no game")
        )
    }
}

#[derive(Debug)]
pub struct Streamer {
    pub login: String,
    pub channel_id: String,
    pub settings: StreamerSettings,
    pub is_online: bool,
    pub stream_up: Option<Instant>,
    pub online_at: Option<Instant>,
    pub offline_at: Option<Instant>,
    pub channel_points: i64,
    /// The balance from the first context load, for the shutdown report.
    pub start_points: Option<i64>,
    pub community_goals: HashMap<String, CommunityGoal>,
    pub multipliers: Vec<f64>,
    pub stream: Stream,
    pub raid_id: Option<String>,
    /// reason -> (counter, amount)
    pub history: BTreeMap<String, (i64, i64)>,
    /// Bumped on every online/offline change, so slow refreshes can tell they went stale.
    pub state_rev: u64,
    /// Bumped on every balance update from PubSub, for the same reason.
    pub points_rev: u64,
}

impl Streamer {
    pub fn new(login: &str, channel_id: String, settings: StreamerSettings) -> Self {
        let mut stream = Stream::default();
        stream.init_watch_streak();
        Self {
            login: login.to_lowercase(),
            channel_id,
            settings,
            is_online: false,
            stream_up: None,
            online_at: None,
            offline_at: None,
            channel_points: 0,
            start_points: None,
            community_goals: HashMap::new(),
            multipliers: Vec::new(),
            stream,
            raid_id: None,
            history: BTreeMap::new(),
            state_rev: 0,
            points_rev: 0,
        }
    }

    /// Returns true when the state changed.
    pub fn set_online(&mut self) -> bool {
        if self.is_online {
            return false;
        }
        self.online_at = Some(Instant::now());
        self.is_online = true;
        self.state_rev += 1;
        self.stream.init_watch_streak();
        true
    }

    pub fn set_offline(&mut self) -> bool {
        // even when already offline: a stream-down must invalidate refreshes still in flight
        self.state_rev += 1;
        if !self.is_online {
            return false;
        }
        self.offline_at = Some(Instant::now());
        self.is_online = false;
        self.stream.pause_watch();
        true
    }

    pub fn update_history(&mut self, reason: &str, earned: i64, counter: i64) {
        let e = self.history.entry(reason.to_string()).or_default();
        e.0 += counter;
        e.1 += earned;
        if reason == "WATCH_STREAK" {
            self.stream.watch_streak_missing = false;
        }
    }

    pub fn print_history(&self) -> String {
        self.history
            .iter()
            .filter(|(_, (c, _))| *c != 0)
            .map(|(k, (c, a))| format!("{k} ({c} times, {} gained)", millify(*a)))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn stream_up_elapsed(&self) -> bool {
        self.stream_up.is_none_or(|t| t.elapsed().as_secs() > 120)
    }

    pub fn drops_condition(&self) -> bool {
        self.settings.claim_drops && self.is_online && !self.stream.campaign_ids.is_empty()
    }

    pub fn total_multiplier(&self) -> f64 {
        self.multipliers.iter().sum()
    }

    /// Seconds to wait from prediction start before betting.
    pub fn prediction_window(&self, window: f64) -> f64 {
        let b = &self.settings.bet;
        match b.delay_mode {
            DelayMode::FromStart => b.delay.min(window),
            DelayMode::FromEnd => (window - b.delay).max(0.0),
            DelayMode::Percentage => window * b.delay,
        }
    }

    /// Eligible for the watch-streak priority: streak not yet earned, and a real new stream.
    pub fn wants_streak(&self) -> bool {
        self.settings.watch_streak
            && self.stream.watch_streak_missing
            && self
                .offline_at
                .is_none_or(|t| t.elapsed().as_secs() / 60 > 30)
            && self.stream.minute_watched < 7.0
    }
}

impl std::fmt::Display for Streamer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({} points)",
            self.login,
            millify(self.channel_points)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_changes_bump_revision() {
        let cfg: crate::config::Config = toml::from_str("username = \"u\"").unwrap();
        let mut s = Streamer::new("A", "1".into(), cfg.settings_for("a"));
        let rev = s.state_rev;
        assert!(s.set_online());
        assert!(!s.set_online()); // no change, no bump
        assert_eq!(s.state_rev, rev + 1);
        s.stream.update_minute_watched();
        assert!(s.set_offline());
        assert_eq!(s.state_rev, rev + 2);
        // a refresh that captured `rev` must now see it is stale
        assert_ne!(s.state_rev, rev);
        assert!(s.stream.minute_watched_at.is_none());
        // an authoritative stream-down still invalidates refreshes when already offline
        assert!(!s.set_offline());
        assert_eq!(s.state_rev, rev + 3);
    }
}
