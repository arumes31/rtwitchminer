//! Twitch PubSub client, ported from upstream WebSocketsPool.py / TwitchWebSocket.py.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use rand::RngExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info};

use crate::bet::{Bet, millify};
use crate::config::Event;
use crate::miner::{Miner, Prediction};
use crate::streamer::CommunityGoal;
use crate::twitch::random_token;

const URL: &str = "wss://pubsub-edge.twitch.tv/v1";
const TOPICS_PER_CONNECTION: usize = 50;

#[derive(Clone)]
pub struct Topic {
    pub name: String,
    pub id: String,
    pub user: bool,
}

/// Subscribes the topics upstream does: user topics plus per-channel topics by settings.
pub fn topics(m: &Miner) -> Vec<Topic> {
    let user = |name: &str| Topic {
        name: name.into(),
        id: m.tw.user_id.clone(),
        user: true,
    };
    let mut t = vec![user("community-points-user-v1")];
    if m.streamers
        .iter()
        .any(|s| s.lock().unwrap().settings.make_predictions)
    {
        t.push(user("predictions-user-v1"));
    }
    for s in &m.streamers {
        let s = s.lock().unwrap();
        let ch = |name: &str| Topic {
            name: name.into(),
            id: s.channel_id.clone(),
            user: false,
        };
        t.push(ch("video-playback-by-id"));
        if s.settings.follow_raid {
            t.push(ch("raid"));
        }
        if s.settings.make_predictions {
            t.push(ch("predictions-channel-v1"));
        }
        if s.settings.claim_moments {
            t.push(ch("community-moments-channel-v1"));
        }
        if s.settings.community_goals {
            t.push(ch("community-points-channel-v1"));
        }
    }
    t
}

pub fn start(m: Arc<Miner>) {
    let all = topics(&m);
    for (n, chunk) in all.chunks(TOPICS_PER_CONNECTION).enumerate() {
        tokio::spawn(connection(m.clone(), n, chunk.to_vec()));
    }
}

async fn connection(m: Arc<Miner>, n: usize, topics: Vec<Topic>) {
    loop {
        let wait = match run_once(&m, n, &topics).await {
            // the server asked us to move: come back quickly so few events are missed
            Ok(()) => {
                let secs = rand::rng().random_range(1..=5);
                info!("#{n} - Twitch asked to reconnect, reconnecting in {secs}s");
                secs
            }
            Err(e) => {
                error!("#{n} - WebSocket error: {e:#}");
                info!("#{n} - Reconnecting to Twitch PubSub server in ~60 seconds");
                60
            }
        };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

async fn run_once(m: &Arc<Miner>, n: usize, topics: &[Topic]) -> anyhow::Result<()> {
    let (ws, _) = tokio_tungstenite::connect_async(URL).await?;
    let (mut tx, mut rx) = ws.split();
    for t in topics {
        let mut data = json!({"topics": [format!("{}.{}", t.name, t.id)]});
        if t.user {
            data["auth_token"] = json!(m.tw.token);
        }
        tx.send(Message::Text(
            json!({"type": "LISTEN", "nonce": random_token(30), "data": data})
                .to_string()
                .into(),
        ))
        .await?;
    }
    let ping = || Message::Text(r#"{"type":"PING"}"#.into());
    tx.send(ping()).await?;
    let mut last_pong = Instant::now();
    let mut next_ping = Instant::now() + Duration::from_secs(rand::rng().random_range(25..30));
    let mut last_msg: Option<(String, String)> = None;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(next_ping.into()) => {
                if last_pong.elapsed() > Duration::from_secs(5 * 60) {
                    anyhow::bail!("the last PONG was received more than 5 minutes ago");
                }
                tx.send(ping()).await?;
                next_ping = Instant::now() + Duration::from_secs(rand::rng().random_range(25..30));
            }
            msg = rx.next() => {
                let Some(msg) = msg else { anyhow::bail!("connection closed") };
                let text = match msg? {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => anyhow::bail!("WebSocket closed"),
                    _ => continue,
                };
                debug!("#{n} - Received: {}", text.trim());
                let v: Value = serde_json::from_str(&text)?;
                match v["type"].as_str() {
                    Some("PONG") => last_pong = Instant::now(),
                    Some("RECONNECT") => return Ok(()),
                    Some("RESPONSE") => {
                        let err = v["error"].as_str().unwrap_or_default();
                        if !err.is_empty() {
                            error!("Error while trying to listen for a topic: {err}");
                            if err.contains("ERR_BADAUTH") {
                                error!("ERR_BADAUTH: the saved token is likely outdated. Delete cookies/{}.json and log in again.", m.tw.login);
                            }
                        }
                    }
                    Some("MESSAGE") => {
                        let Some(msg) = parse(&v["data"]) else { continue };
                        let key = (msg.timestamp.clone(), msg.identifier());
                        if last_msg.as_ref() == Some(&key) {
                            continue;
                        }
                        last_msg = Some(key);
                        // state changes apply in receive order; only GQL follow-ups run in the background
                        handle(m, msg);
                    }
                    _ => {}
                }
            }
        }
    }
}

pub struct PubsubMessage {
    pub topic: String,
    pub kind: String,
    pub message: Value,
    pub data: Value,
    pub timestamp: String,
    pub channel_id: String,
}

impl PubsubMessage {
    fn identifier(&self) -> String {
        format!("{}.{}.{}", self.kind, self.topic, self.channel_id)
    }
}

fn server_time(v: &Value) -> String {
    let secs = v["server_time"]
        .as_f64()
        .unwrap_or_else(|| Timestamp::now().as_millisecond() as f64 / 1000.0);
    Timestamp::from_millisecond((secs * 1000.0) as i64)
        .unwrap_or_else(|_| Timestamp::now())
        .to_string()
}

pub fn parse(data: &Value) -> Option<PubsubMessage> {
    let (topic, topic_id) = data["topic"].as_str()?.split_once('.')?;
    let message: Value = serde_json::from_str(data["message"].as_str()?).ok()?;
    let kind = message["type"].as_str().unwrap_or_default().to_string();
    let d = message["data"].clone();
    let timestamp = if d.is_null() {
        server_time(&message)
    } else {
        d["timestamp"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| server_time(&d))
    };
    let channel_id = [
        &d["prediction"]["channel_id"],
        &d["claim"]["channel_id"],
        &d["channel_id"],
        &d["balance"]["channel_id"],
    ]
    .iter()
    .find_map(|v| v.as_str())
    .unwrap_or(topic_id)
    .to_string();
    Some(PubsubMessage {
        topic: topic.into(),
        kind,
        message,
        data: d,
        timestamp,
        channel_id,
    })
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap_or_else(|_| Timestamp::now())
}

/// Records analytics; the file writes happen in order on the analytics writer thread.
fn record(m: &Miner, f: impl FnOnce(&crate::analytics::Analytics)) {
    if let Some(a) = &m.analytics {
        f(a);
    }
}

/// Runs a slow follow-up (a GQL call) without blocking the read loop.
fn later<F, Fut>(m: &Arc<Miner>, f: F)
where
    F: FnOnce(Arc<Miner>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(f(m.clone()));
}

fn handle(m: &Arc<Miner>, msg: PubsubMessage) {
    let Some(i) = m.index_of(&msg.channel_id) else {
        return;
    };
    let d = &msg.data;
    match (msg.topic.as_str(), msg.kind.as_str()) {
        ("community-points-user-v1", kind @ ("points-earned" | "points-spent")) => {
            let balance = d["balance"]["balance"].as_i64().unwrap_or(0);
            let reason = d["point_gain"]["reason_code"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let login = {
                let mut s = m.s(i);
                s.channel_points = balance;
                s.points_rev += 1;
                s.login.clone()
            };
            {
                let (login, label) = (
                    login.clone(),
                    if kind == "points-earned" {
                        reason.clone()
                    } else {
                        "Spent".to_string()
                    },
                );
                record(m, move |a| a.series(&login, balance, &label));
            }
            if kind == "points-earned" {
                let earned = d["point_gain"]["total_points"].as_i64().unwrap_or(0);
                let desc = {
                    let mut s = m.s(i);
                    s.update_history(&reason, earned, 1);
                    s.to_string()
                };
                let text = format!("+{earned} → {desc} - Reason: {reason}.");
                match Event::from_reason(&reason) {
                    Some(e) => m.event(e, &text),
                    None => info!("{text}"),
                }
                record(m, move |a| {
                    a.annotation(&login, &reason, &format!("+{earned} - {reason}"))
                });
            }
        }
        ("community-points-user-v1", "claim-available") => {
            if let Some(id) = d["claim"]["id"].as_str().map(String::from) {
                later(m, move |m| async move { m.claim_bonus(i, &id).await });
            }
        }
        ("video-playback-by-id", "stream-up") => m.s(i).stream_up = Some(Instant::now()),
        ("video-playback-by-id", "stream-down") => m.set_offline(i),
        ("video-playback-by-id", "viewcount") => {
            if m.s(i).stream_up_elapsed() {
                later(m, move |m| async move { m.check_streamer_online(i).await });
            }
        }
        ("raid", "raid_update_v2") => {
            let raid = &msg.message["raid"];
            if let (Some(id), Some(target)) = (raid["id"].as_str(), raid["target_login"].as_str()) {
                let (id, target) = (id.to_string(), target.to_string());
                later(
                    m,
                    move |m| async move { m.join_raid(i, &id, &target).await },
                );
            }
        }
        ("community-moments-channel-v1", "active") => {
            if let Some(id) = d["moment_id"].as_str().map(String::from) {
                later(m, move |m| async move { m.claim_moment(i, &id).await });
            }
        }
        ("predictions-channel-v1", kind) => prediction_channel(m, i, kind, d, &msg.timestamp),
        ("predictions-user-v1", kind) => prediction_user(m, i, kind, d),
        ("community-points-channel-v1", kind) => {
            let goal = &d["community_goal"];
            {
                let mut s = m.s(i);
                match kind {
                    "community-goal-created" | "community-goal-updated" => {
                        let g = CommunityGoal::from_pubsub(goal);
                        s.community_goals.insert(g.id.clone(), g);
                    }
                    "community-goal-deleted" => {
                        if let Some(id) = goal["id"].as_str() {
                            s.community_goals.remove(id);
                        }
                    }
                    _ => return,
                }
            }
            if kind != "community-goal-deleted" {
                later(m, move |m| async move {
                    m.contribute_to_community_goals(i).await
                });
            }
        }
        _ => {}
    }
}

fn prediction_channel(m: &Arc<Miner>, i: usize, kind: &str, d: &Value, timestamp: &str) {
    let ev = &d["event"];
    let Some(event_id) = ev["id"].as_str().map(String::from) else {
        return;
    };
    let status = ev["status"].as_str().unwrap_or_default().to_string();
    match kind {
        "event-created" => {
            if status != "ACTIVE" || m.predictions.lock().unwrap().contains_key(&event_id) {
                return;
            }
            let (online, points, minimum, settings, window, desc) = {
                let s = m.s(i);
                let w =
                    s.prediction_window(ev["prediction_window_seconds"].as_f64().unwrap_or(0.0));
                (
                    s.is_online,
                    s.channel_points,
                    s.settings.bet.minimum_points,
                    s.settings.bet.clone(),
                    w,
                    s.to_string(),
                )
            };
            let created_at = ts(ev["created_at"].as_str().unwrap_or_default());
            let elapsed = ts(timestamp).duration_since(created_at).as_secs_f64();
            let start_after = ((window - elapsed) * 100.0).round() / 100.0;
            if !online || start_after <= 0.0 {
                return;
            }
            // from_secs_f64 panics on a window Twitch sends too large to be a duration
            let Ok(wait) = Duration::try_from_secs_f64(start_after) else {
                return;
            };
            if points <= minimum {
                m.event(Event::BetFilters, &format!("{desc} have only {points} channel points and the minimum for bet is: {minimum}"));
                return;
            }
            let title = ev["title"].as_str().unwrap_or_default().trim().to_string();
            m.event(
                Event::BetStart,
                &format!("Place the bet after: {start_after}s for: {desc} - {title}"),
            );
            m.predictions.lock().unwrap().insert(
                event_id.clone(),
                Prediction {
                    streamer: i,
                    title,
                    status,
                    bet: Bet::new(&ev["outcomes"], settings),
                    bet_confirmed: false,
                    bet_submitted: false,
                },
            );
            let m = m.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                m.make_prediction(event_id).await;
            });
        }
        "event-updated" => {
            let mut preds = m.predictions.lock().unwrap();
            if let Some(p) = preds.get_mut(&event_id) {
                // a finished event without our bet gets no result message: forget it here
                if matches!(status.as_str(), "RESOLVED" | "CANCELED") && !p.bet_submitted {
                    preds.remove(&event_id);
                    return;
                }
                // our bet's result may be lost in a reconnect: forget the entry later anyway
                if matches!(status.as_str(), "RESOLVED" | "CANCELED") {
                    let (m, id) = (m.clone(), event_id.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                        m.predictions.lock().unwrap().remove(&id);
                    });
                }
                p.status = status;
                // once decided, the numbers stay as they were when the bet was placed
                if p.bet.decision.is_none() {
                    p.bet.update_outcomes(&ev["outcomes"]);
                }
            }
        }
        _ => {}
    }
}

fn prediction_user(m: &Arc<Miner>, i: usize, kind: &str, d: &Value) {
    let Some(event_id) = d["prediction"]["event_id"].as_str() else {
        return;
    };
    let mut preds = m.predictions.lock().unwrap();
    let Some(p) = preds.get_mut(event_id) else {
        return;
    };
    let Some(decision) = p.bet.decision.clone() else {
        return;
    };
    let title = p.title.clone();
    let login = m.s(i).login.clone();
    match kind {
        "prediction-result" if p.bet_confirmed => {
            let r = &d["prediction"]["result"];
            let rtype = r["type"].as_str().unwrap_or_default().to_string();
            let won = r["points_won"].as_i64().unwrap_or(0);
            let changes = settle(&rtype, decision.amount, won);
            let gained = changes[0].1;
            let action = match rtype.as_str() {
                "LOSE" => "Lost",
                "REFUND" => "Refunded",
                _ => "Gained",
            };
            let o = &p.bet.outcomes[decision.choice];
            let text = format!(
                "{login} - {title} - Decision: {}: {} ({}) - Result: {rtype}, {action}: {}{}",
                decision.choice,
                o.title,
                o.color,
                if gained >= 0 { "+" } else { "" },
                millify(gained)
            );
            drop(preds);
            let event = match rtype.as_str() {
                "WIN" => Some(Event::BetWin),
                "LOSE" => Some(Event::BetLose),
                "REFUND" => Some(Event::BetRefund),
                _ => None,
            };
            match event {
                Some(e) => m.event(e, &text),
                None => info!("{text}"),
            }
            {
                let mut s = m.s(i);
                for (reason, earned, counter) in changes {
                    s.update_history(reason, earned, counter);
                }
            }
            record(m, move |a| a.annotation(&login, &rtype, &title));
            m.predictions.lock().unwrap().remove(event_id);
        }
        // the confirmation was missed (e.g. during a reconnect): still settle the entry
        "prediction-result" => {
            drop(preds);
            m.predictions.lock().unwrap().remove(event_id);
        }
        "prediction-made" => {
            p.bet_confirmed = true;
            drop(preds);
            record(m, move |a| {
                a.annotation(
                    &login,
                    "PREDICTION_MADE",
                    &format!("Decision: {} - {title}", decision.choice),
                )
            });
        }
        _ => {}
    }
}

/// History changes for a finished bet as (reason, earned, counter); the first is the net result.
/// The points-earned message already counted the payout (a win under PREDICTION, the returned
/// stake under REFUND), so that entry is undone.
fn settle(rtype: &str, placed: i64, won: i64) -> Vec<(&'static str, i64, i64)> {
    match rtype {
        "REFUND" => vec![("PREDICTION", 0, 1), ("REFUND", -placed, -1)],
        "WIN" => vec![("PREDICTION", won - placed, 1), ("PREDICTION", -won, -1)],
        _ => vec![("PREDICTION", won - placed, 1)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_nets_out_the_payout_message() {
        let net = |rtype: &str, won: i64, earned_msg: Option<(&'static str, i64)>| {
            let mut h = std::collections::BTreeMap::<&str, (i64, i64)>::new();
            if let Some((reason, amount)) = earned_msg {
                let e = h.entry(reason).or_default();
                e.0 += 1;
                e.1 += amount;
            }
            for (reason, earned, counter) in settle(rtype, 100, won) {
                let e = h.entry(reason).or_default();
                e.0 += counter;
                e.1 += earned;
            }
            h
        };
        // won 250 on a 100 stake: +150 once
        let h = net("WIN", 250, Some(("PREDICTION", 250)));
        assert_eq!(h["PREDICTION"], (1, 150));
        let h = net("LOSE", 0, None);
        assert_eq!(h["PREDICTION"], (1, -100));
        // the refunded stake leaves no trace
        let h = net("REFUND", 100, Some(("REFUND", 100)));
        assert_eq!(h["PREDICTION"], (1, 0));
        assert_eq!(h["REFUND"], (0, 0));
    }

    #[test]
    fn parse_points_message() {
        let inner = json!({"type": "points-earned", "data": {"timestamp": "2026-01-01T00:00:00Z", "channel_id": "42",
            "balance": {"balance": 100, "channel_id": "42"}, "point_gain": {"reason_code": "WATCH", "total_points": 10}}});
        let data = json!({"topic": "community-points-user-v1.7", "message": inner.to_string()});
        let m = parse(&data).unwrap();
        assert_eq!(m.topic, "community-points-user-v1");
        assert_eq!(m.channel_id, "42");
        assert_eq!(m.kind, "points-earned");
        assert_eq!(m.identifier(), "points-earned.community-points-user-v1.42");
    }

    #[test]
    fn parse_raid_falls_back_to_topic_id() {
        let inner = json!({"type": "raid_update_v2", "raid": {"id": "r", "target_login": "x"}});
        let m = parse(&json!({"topic": "raid.99", "message": inner.to_string()})).unwrap();
        assert_eq!(m.channel_id, "99");
        assert_eq!(m.message["raid"]["target_login"], "x");
    }
}
