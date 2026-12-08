//! Event notifications: Discord, Telegram and a generic webhook.

use tracing::{info, warn};

use crate::config::{Config, DiscordConfig, Event, TelegramConfig, WebhookConfig};

pub struct Notifier {
    http: reqwest::Client,
    discord: Option<DiscordConfig>,
    telegram: Option<TelegramConfig>,
    webhook: Option<WebhookConfig>,
}

fn emoji(e: Event) -> &'static str {
    match e {
        Event::StreamerOnline => "🥳",
        Event::StreamerOffline => "😴",
        Event::GainForRaid
        | Event::GainForClaim
        | Event::GainForWatch
        | Event::GainForWatchStreak => "🚀",
        Event::BetWin | Event::BetLose | Event::BetRefund => "📊",
        Event::BetFilters => "📌",
        Event::BetGeneral | Event::BetStart => "🍀",
        Event::BetFailed => "😥",
        Event::BonusClaim => "🎁",
        Event::MomentClaim => "🎥",
        Event::JoinRaid => "🎭",
        Event::DropClaim | Event::DropStatus => "📦",
        Event::ChatMention => "💬",
    }
}

impl Notifier {
    pub fn new(cfg: &Config) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            discord: cfg.discord.clone(),
            telegram: cfg.telegram.clone(),
            webhook: cfg.webhook.clone(),
        }
    }

    /// Logs the message and forwards it, in the background, to every target subscribed to `event`.
    pub fn event(&self, event: Event, msg: &str) {
        info!(event = event.name(), "{msg}");
        self.send(event, msg);
    }

    pub fn send(&self, event: Event, msg: &str) {
        let text = format!("{} {msg}", emoji(event));
        if let Some(d) = self.discord.as_ref().filter(|d| d.events.contains(&event)) {
            let req = self
                .http
                .post(&d.webhook)
                // chat text is forwarded as-is: never let it ping @everyone, roles or users
                .json(&serde_json::json!({
                    "content": text,
                    "username": "rtwitchminer",
                    "allowed_mentions": {"parse": []},
                }));
            spawn(req, "Discord");
        }
        if let Some(t) = self.telegram.as_ref().filter(|t| t.events.contains(&event)) {
            let req = self
                .http
                .post(format!(
                    "https://api.telegram.org/bot{}/sendMessage",
                    t.token
                ))
                .form(&[
                    ("chat_id", t.chat_id.to_string()),
                    ("text", text.clone()),
                    ("disable_web_page_preview", "true".into()),
                    ("disable_notification", t.disable_notification.to_string()),
                ]);
            spawn(req, "Telegram");
        }
        if let Some(w) = self.webhook.as_ref().filter(|w| w.events.contains(&event)) {
            let q = [("event_name", event.name()), ("message", msg)];
            let req = if w.method.eq_ignore_ascii_case("post") {
                self.http.post(&w.endpoint)
            } else {
                self.http.get(&w.endpoint)
            };
            spawn(req.query(&q), "Webhook");
        }
    }
}

fn spawn(req: reqwest::RequestBuilder, name: &'static str) {
    tokio::spawn(async move {
        match req.send().await {
            Ok(r) if !r.status().is_success() => {
                warn!("{name} notification failed: {}", r.status())
            }
            // the URL can hold a bot token or webhook secret
            Err(e) => warn!("{name} notification failed: {}", e.without_url()),
            _ => {}
        }
    });
}
