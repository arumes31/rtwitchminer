use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Priority {
    Order,
    Streak,
    Drops,
    Subscribed,
    PointsAscending,
    PointsDescending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum FollowersOrder {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ChatPresence {
    Always,
    Never,
    Online,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Strategy {
    MostVoted,
    HighOdds,
    Percentage,
    SmartMoney,
    Smart,
    #[serde(rename = "NUMBER_1")]
    Number1,
    #[serde(rename = "NUMBER_2")]
    Number2,
    #[serde(rename = "NUMBER_3")]
    Number3,
    #[serde(rename = "NUMBER_4")]
    Number4,
    #[serde(rename = "NUMBER_5")]
    Number5,
    #[serde(rename = "NUMBER_6")]
    Number6,
    #[serde(rename = "NUMBER_7")]
    Number7,
    #[serde(rename = "NUMBER_8")]
    Number8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DelayMode {
    FromStart,
    FromEnd,
    Percentage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Condition {
    Gt,
    Lt,
    Gte,
    Lte,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKey {
    PercentageUsers,
    OddsPercentage,
    Odds,
    TopPoints,
    TotalUsers,
    TotalPoints,
    DecisionUsers,
    DecisionPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct FilterCondition {
    pub by: OutcomeKey,
    #[serde(rename = "where")]
    pub condition: Condition,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Event {
    StreamerOnline,
    StreamerOffline,
    GainForRaid,
    GainForClaim,
    GainForWatch,
    GainForWatchStreak,
    BetWin,
    BetLose,
    BetRefund,
    BetFilters,
    BetGeneral,
    BetFailed,
    BetStart,
    BonusClaim,
    MomentClaim,
    JoinRaid,
    DropClaim,
    DropStatus,
    ChatMention,
}

impl Event {
    pub fn name(self) -> &'static str {
        match self {
            Event::StreamerOnline => "STREAMER_ONLINE",
            Event::StreamerOffline => "STREAMER_OFFLINE",
            Event::GainForRaid => "GAIN_FOR_RAID",
            Event::GainForClaim => "GAIN_FOR_CLAIM",
            Event::GainForWatch => "GAIN_FOR_WATCH",
            Event::GainForWatchStreak => "GAIN_FOR_WATCH_STREAK",
            Event::BetWin => "BET_WIN",
            Event::BetLose => "BET_LOSE",
            Event::BetRefund => "BET_REFUND",
            Event::BetFilters => "BET_FILTERS",
            Event::BetGeneral => "BET_GENERAL",
            Event::BetFailed => "BET_FAILED",
            Event::BetStart => "BET_START",
            Event::BonusClaim => "BONUS_CLAIM",
            Event::MomentClaim => "MOMENT_CLAIM",
            Event::JoinRaid => "JOIN_RAID",
            Event::DropClaim => "DROP_CLAIM",
            Event::DropStatus => "DROP_STATUS",
            Event::ChatMention => "CHAT_MENTION",
        }
    }

    pub fn from_reason(reason: &str) -> Option<Event> {
        match reason {
            "RAID" => Some(Event::GainForRaid),
            "CLAIM" => Some(Event::GainForClaim),
            "WATCH" => Some(Event::GainForWatch),
            "WATCH_STREAK" => Some(Event::GainForWatchStreak),
            _ => None,
        }
    }
}

/// Bet settings as written in the config: every field optional so a streamer can override a few.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BetConfig {
    pub strategy: Option<Strategy>,
    pub percentage: Option<f64>,
    pub percentage_gap: Option<f64>,
    pub max_points: Option<i64>,
    pub minimum_points: Option<i64>,
    pub stealth_mode: Option<bool>,
    pub filter_condition: Option<FilterCondition>,
    pub delay: Option<f64>,
    pub delay_mode: Option<DelayMode>,
}

impl BetConfig {
    /// Rejects numbers the bet maths cannot work with; `nan` and `inf` are valid TOML.
    fn check(&self, at: &str) -> Result<()> {
        for (name, v) in [
            ("percentage", self.percentage),
            ("percentage_gap", self.percentage_gap),
        ] {
            if v.is_some_and(|v| !(0.0..=100.0).contains(&v)) {
                bail!("{at}: {name} must be between 0 and 100");
            }
        }
        for (name, v) in [
            ("max_points", self.max_points),
            ("minimum_points", self.minimum_points),
        ] {
            if v.is_some_and(|v| v < 0) {
                bail!("{at}: {name} must not be negative");
            }
        }
        if self.delay.is_some_and(|v| !v.is_finite() || v < 0.0) {
            bail!("{at}: delay must be 0 or more");
        }
        if self.filter_condition.is_some_and(|f| !f.value.is_finite()) {
            bail!("{at}: filter_condition value must be a number");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamerConfig {
    pub make_predictions: Option<bool>,
    pub follow_raid: Option<bool>,
    pub claim_drops: Option<bool>,
    pub claim_moments: Option<bool>,
    pub watch_streak: Option<bool>,
    pub community_goals: Option<bool>,
    pub chat: Option<ChatPresence>,
    #[serde(default)]
    pub bet: BetConfig,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BetSettings {
    pub strategy: Strategy,
    pub percentage: f64,
    pub percentage_gap: f64,
    pub max_points: i64,
    pub minimum_points: i64,
    pub stealth_mode: bool,
    pub filter_condition: Option<FilterCondition>,
    pub delay: f64,
    pub delay_mode: DelayMode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamerSettings {
    pub make_predictions: bool,
    pub follow_raid: bool,
    pub claim_drops: bool,
    pub claim_moments: bool,
    pub watch_streak: bool,
    pub community_goals: bool,
    pub chat: ChatPresence,
    pub bet: BetSettings,
}

impl StreamerConfig {
    /// Settings priority: this override, then `base`, then the upstream defaults.
    pub fn resolve(&self, base: &StreamerConfig) -> StreamerSettings {
        let b = &self.bet;
        let d = &base.bet;
        StreamerSettings {
            make_predictions: self
                .make_predictions
                .or(base.make_predictions)
                .unwrap_or(true),
            follow_raid: self.follow_raid.or(base.follow_raid).unwrap_or(true),
            claim_drops: self.claim_drops.or(base.claim_drops).unwrap_or(true),
            claim_moments: self.claim_moments.or(base.claim_moments).unwrap_or(true),
            watch_streak: self.watch_streak.or(base.watch_streak).unwrap_or(true),
            community_goals: self
                .community_goals
                .or(base.community_goals)
                .unwrap_or(false),
            chat: self.chat.or(base.chat).unwrap_or(ChatPresence::Online),
            bet: BetSettings {
                strategy: b.strategy.or(d.strategy).unwrap_or(Strategy::Smart),
                percentage: b.percentage.or(d.percentage).unwrap_or(5.0),
                percentage_gap: b.percentage_gap.or(d.percentage_gap).unwrap_or(20.0),
                max_points: b.max_points.or(d.max_points).unwrap_or(50_000),
                minimum_points: b.minimum_points.or(d.minimum_points).unwrap_or(0),
                stealth_mode: b.stealth_mode.or(d.stealth_mode).unwrap_or(false),
                filter_condition: b.filter_condition.or(d.filter_condition),
                delay: b.delay.or(d.delay).unwrap_or(6.0),
                delay_mode: b.delay_mode.or(d.delay_mode).unwrap_or(DelayMode::FromEnd),
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoggerConfig {
    pub save: bool,
    pub console_level: String,
    pub file_level: String,
    pub time_zone: Option<String>,
    pub less: bool,
    /// Days of rotated log files to keep; 0 keeps them all.
    pub keep_days: usize,
}

impl Default for LoggerConfig {
    fn default() -> Self {
        Self {
            save: true,
            console_level: "info".into(),
            file_level: "info".into(),
            time_zone: None,
            less: false,
            keep_days: 7,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AnalyticsConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// Dashboard refresh in minutes.
    pub refresh: u64,
    pub days_ago: u64,
    /// Host names the dashboard may be opened under, besides IP addresses and `localhost`.
    pub allowed_hosts: Vec<String>,
}

impl Default for AnalyticsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: "127.0.0.1".into(),
            port: 5000,
            refresh: 5,
            days_ago: 7,
            allowed_hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscordConfig {
    pub webhook: String,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelegramConfig {
    pub chat_id: i64,
    pub token: String,
    pub events: Vec<Event>,
    #[serde(default)]
    pub disable_notification: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookConfig {
    pub endpoint: String,
    #[serde(default = "default_method")]
    pub method: String,
    pub events: Vec<Event>,
}

fn default_method() -> String {
    "POST".into()
}

fn default_priority() -> Vec<Priority> {
    vec![Priority::Streak, Priority::Drops, Priority::Order]
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub username: String,
    #[serde(default)]
    pub claim_drops_startup: bool,
    #[serde(default = "default_priority")]
    pub priority: Vec<Priority>,
    #[serde(default)]
    pub disable_at_in_nickname: bool,
    #[serde(default)]
    pub streamers: Vec<String>,
    #[serde(default)]
    pub blacklist: Vec<String>,
    #[serde(default)]
    pub followers: bool,
    #[serde(default)]
    pub followers_order: FollowersOrder,
    #[serde(default)]
    pub logger: LoggerConfig,
    #[serde(default)]
    pub analytics: AnalyticsConfig,
    pub discord: Option<DiscordConfig>,
    pub telegram: Option<TelegramConfig>,
    pub webhook: Option<WebhookConfig>,
    #[serde(default)]
    pub streamer_settings: StreamerConfig,
    /// Per-streamer overrides keyed by login.
    #[serde(default)]
    pub streamer: HashMap<String, StreamerConfig>,
}

/// A Twitch login. The name becomes part of file paths (logs, cookies, analytics), so nothing
/// else gets through.
pub fn valid_login(name: &str) -> bool {
    (1..=25).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Config {
    pub fn load(path: &str) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading config {path}"))?;
        let mut cfg: Config =
            toml::from_str(&text).with_context(|| format!("parsing config {path}"))?;
        if !valid_login(&cfg.username) {
            bail!("set `username` in {path} to your Twitch login (letters, digits and _)");
        }
        cfg.normalize_overrides()?;
        cfg.streamer_settings.bet.check("[streamer_settings.bet]")?;
        for (login, s) in &cfg.streamer {
            s.bet.check(&format!("[streamer.{login}.bet]"))?;
        }
        Ok(cfg)
    }

    /// Logins are matched lowercase, so override keys are too.
    fn normalize_overrides(&mut self) -> Result<()> {
        let mut out = HashMap::new();
        for (k, v) in std::mem::take(&mut self.streamer) {
            let key = k.trim().to_lowercase();
            if out.insert(key.clone(), v).is_some() {
                bail!("[streamer.{key}] is configured more than once");
            }
        }
        self.streamer = out;
        Ok(())
    }

    pub fn settings_for(&self, login: &str) -> StreamerSettings {
        self.streamer
            .get(login)
            .cloned()
            .unwrap_or_default()
            .resolve(&self.streamer_settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bet_numbers_are_checked() {
        let bet = |toml: &str| toml::from_str::<BetConfig>(toml).unwrap().check("bet");
        assert!(bet("percentage = 5\ndelay = 6\nmax_points = 50000").is_ok());
        for bad in [
            "percentage = 500",
            "percentage = nan",
            "percentage_gap = -1",
            "max_points = -1",
            "delay = inf",
            "delay = nan",
            "delay = -2",
        ] {
            assert!(bet(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn username_must_be_a_login() {
        assert!(valid_login("Some_User1"));
        for bad in [
            "",
            "your-twitch-login",
            "../x",
            "a/b",
            "a b",
            &"a".repeat(26),
        ] {
            assert!(!valid_login(bad), "{bad}");
        }
    }

    #[test]
    fn override_keys_are_case_insensitive() {
        let mut cfg: Config = toml::from_str(
            "username = \"u\"
[streamer.SomeOne]
make_predictions = false
",
        )
        .unwrap();
        cfg.normalize_overrides().unwrap();
        assert!(!cfg.settings_for("someone").make_predictions);
        let mut dup: Config = toml::from_str(
            "username = \"u\"
[streamer.A]
[streamer.a]
",
        )
        .unwrap();
        assert!(dup.normalize_overrides().is_err());
    }

    #[test]
    fn example_config_parses_and_overrides_merge() {
        let cfg: Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        let base = cfg.settings_for("someone");
        assert_eq!(base.bet.strategy, Strategy::Smart);
        assert_eq!(base.bet.percentage, 5.0);
        let over = cfg.settings_for("examplestreamer");
        assert!(!over.make_predictions);
        assert_eq!(over.bet.percentage, 2.0);
        assert_eq!(over.bet.max_points, base.bet.max_points);
    }
}
