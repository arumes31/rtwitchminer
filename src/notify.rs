//! Event notifications: Discord, Telegram and a generic webhook.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::config::{Config, DiscordConfig, Event, TelegramConfig, WebhookConfig};

pub struct Notifier {
    http: reqwest::Client,
    discord: Option<DiscordConfig>,
    telegram: Option<TelegramConfig>,
    webhook: Option<WebhookConfig>,
    /// Discord allows about 5 messages per 2 s per webhook: send one at a time. Holds the end
    /// of a cooldown that the last message ran into.
    discord_queue: Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>>,
    mentions: Limiter,
}

/// Allows `max` calls per `window`, then refuses until the window is over.
pub struct Limiter {
    max: u32,
    window: Duration,
    state: std::sync::Mutex<(std::time::Instant, u32)>,
}

impl Limiter {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            state: std::sync::Mutex::new((std::time::Instant::now(), 0)),
        }
    }

    pub fn allow(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.0.elapsed() >= self.window {
            *s = (std::time::Instant::now(), 0);
        }
        s.1 = s.1.saturating_add(1);
        s.1 <= self.max
    }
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
            discord_queue: Arc::default(),
            mentions: Limiter::new(5, Duration::from_secs(60)),
        }
    }

    /// Logs the message and forwards it, in the background, to every target subscribed to `event`.
    pub fn event(&self, event: Event, msg: &str) {
        info!(event = event.name(), "{msg}");
        self.send(event, msg);
    }

    pub fn send(&self, event: Event, msg: &str) {
        // any viewer can trigger these: the log keeps every mention, the targets get 5 a minute
        if event == Event::ChatMention && !self.mentions.allow() {
            return;
        }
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
            let queue = self.discord_queue.clone();
            tokio::spawn(async move {
                let mut cooldown = queue.lock().await;
                if let Some(until) = cooldown.take() {
                    tokio::time::sleep_until(until).await;
                }
                *cooldown = send_discord(req).await;
            });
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
            // a body stays out of proxy and access logs; a query string does not
            let req = if w.method.eq_ignore_ascii_case("get") {
                self.http
                    .get(&w.endpoint)
                    .query(&[("event_name", event.name()), ("message", msg)])
            } else {
                self.http.post(&w.endpoint).json(&serde_json::json!({
                    "event_name": event.name(),
                    "message": msg,
                }))
            };
            spawn(req, "Webhook");
        }
    }
}

/// Sends, and on 429 waits as long as Discord asks before trying again (3 tries). Returns the
/// end of the cooldown if the last try was rate limited, so the next message waits for it.
async fn send_discord(req: reqwest::RequestBuilder) -> Option<tokio::time::Instant> {
    for try_no in 1..=3 {
        let attempt = req.try_clone()?;
        match attempt.send().await {
            Ok(r) if r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                let wait = retry_after(r.headers());
                if try_no == 3 {
                    warn!("Discord notification dropped: still rate limited");
                    return Some(tokio::time::Instant::now() + wait);
                }
                tokio::time::sleep(wait).await;
            }
            Ok(r) if !r.status().is_success() => {
                warn!("Discord notification failed: {}", r.status());
                return None;
            }
            Err(e) => {
                warn!("Discord notification failed: {}", e.without_url());
                return None;
            }
            Ok(_) => return None,
        }
    }
    None
}

/// Seconds from the `retry-after` header (may be fractional). Capped at an hour, so a broken
/// header cannot stop Discord messages for good.
fn retry_after(h: &reqwest::header::HeaderMap) -> Duration {
    let secs = h
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0)
        .unwrap_or(2.0);
    Duration::from_secs_f64(secs.min(3600.0))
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    #[test]
    fn limiter_refuses_past_max_and_recovers() {
        let l = Limiter::new(2, Duration::from_millis(40));
        assert!(l.allow() && l.allow());
        assert!(!l.allow());
        std::thread::sleep(Duration::from_millis(50));
        assert!(l.allow());
    }

    #[test]
    fn retry_after_parses_and_caps() {
        let mut h = HeaderMap::new();
        assert_eq!(retry_after(&h), Duration::from_secs(2));
        h.insert(RETRY_AFTER, HeaderValue::from_static("0.75"));
        assert_eq!(retry_after(&h), Duration::from_millis(750));
        h.insert(RETRY_AFTER, HeaderValue::from_static("180"));
        assert_eq!(retry_after(&h), Duration::from_secs(180));
        h.insert(RETRY_AFTER, HeaderValue::from_static("1e9"));
        assert_eq!(retry_after(&h), Duration::from_secs(3600));
    }
}
