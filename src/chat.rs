//! Chat presence: one IRC connection (over TLS WebSocket) joins the channels to count as a viewer
//! and to report mentions.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rand::RngExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::config::Event;
use crate::notify::Notifier;

const URL: &str = "wss://irc-ws.chat.twitch.tv:443";
/// Twitch allows 20 joins per 10 seconds per account.
const JOINS_PER_TICK: usize = 20;
const JOIN_TICK: Duration = Duration::from_secs(11);

pub enum Cmd {
    Join(String),
    Part(String),
}

/// Starts the chat task; send it `Cmd`s to join or leave channels.
pub fn start(
    user: String,
    token: String,
    mention: String,
    notify: Arc<Notifier>,
) -> UnboundedSender<Cmd> {
    let (tx, mut cmds) = unbounded_channel();
    tokio::spawn(async move {
        let mention = mention.to_lowercase();
        let mut channels = BTreeSet::new();
        // the join limit is per account, so its pause carries over reconnects
        let mut next_join = tokio::time::Instant::now();
        loop {
            // no channel to sit in: wait for one before connecting
            while channels.is_empty() {
                match cmds.recv().await {
                    Some(c) => apply(&mut channels, c),
                    None => return,
                }
            }
            let secs = match run(
                &user,
                &token,
                &mention,
                &notify,
                &mut channels,
                &mut cmds,
                &mut next_join,
            )
            .await
            {
                // Twitch asked us to move (maintenance): come back quickly
                Ok(()) => rand::rng().random_range(1..=5),
                Err(e) => {
                    warn!("IRC chat: {e:#}");
                    60
                }
            };
            if cmds.is_closed() {
                return;
            }
            // keep track of joins and leaves while waiting to reconnect
            let wait = tokio::time::sleep(Duration::from_secs(secs));
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = &mut wait => break,
                    c = cmds.recv() => match c {
                        Some(c) => apply(&mut channels, c),
                        None => return,
                    },
                }
            }
        }
    });
    tx
}

fn apply(channels: &mut BTreeSet<String>, c: Cmd) {
    match c {
        Cmd::Join(ch) => channels.insert(ch),
        Cmd::Part(ch) => channels.remove(&ch),
    };
}

async fn run(
    user: &str,
    token: &str,
    mention: &str,
    notify: &Notifier,
    channels: &mut BTreeSet<String>,
    cmds: &mut UnboundedReceiver<Cmd>,
    next_join: &mut tokio::time::Instant,
) -> anyhow::Result<()> {
    let (ws, _) = tokio_tungstenite::connect_async(URL).await?;
    let (mut tx, mut rx) = ws.split();
    for line in [format!("PASS oauth:{token}"), format!("NICK {user}")] {
        tx.send(Message::Text(line.into())).await?;
    }
    let mut pending: VecDeque<String> = channels.iter().cloned().collect();
    let mut tick = tokio::time::interval_at(*next_join, JOIN_TICK);
    // a stalled send must not release several join batches back to back
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_msg = Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                // Twitch PINGs about every 5 minutes; silence means a dead connection
                if last_msg.elapsed() > Duration::from_secs(6 * 60) {
                    anyhow::bail!("no message for 6 minutes");
                }
                // one line per channel: 20 long logins in one line would pass IRC's 512 bytes
                let batch: Vec<String> = pending.drain(..pending.len().min(JOINS_PER_TICK)).collect();
                if !batch.is_empty() {
                    for ch in batch {
                        tx.send(Message::Text(format!("JOIN #{ch}").into())).await?;
                    }
                    // count the pause from the end of a batch, in case the sends were slow
                    tick.reset();
                    *next_join = tokio::time::Instant::now() + JOIN_TICK;
                }
            }
            c = cmds.recv() => match c {
                None => return Ok(()),
                Some(Cmd::Join(ch)) => {
                    if channels.insert(ch.clone()) {
                        pending.push_back(ch);
                    }
                }
                Some(Cmd::Part(ch)) => {
                    if channels.remove(&ch) {
                        match pending.iter().position(|p| *p == ch) {
                            Some(p) => drop(pending.remove(p)),
                            None => tx.send(Message::Text(format!("PART #{ch}").into())).await?,
                        }
                    }
                }
            },
            msg = rx.next() => {
                let Some(msg) = msg else { anyhow::bail!("connection closed") };
                last_msg = Instant::now();
                let Message::Text(text) = msg? else { continue };
                let mut reconnect = false;
                for line in text.lines() {
                    if let Some(rest) = line.strip_prefix("PING") {
                        tx.send(Message::Text(format!("PONG{rest}").into())).await?;
                    } else if let Some((nick, channel, msg)) = parse_privmsg(line) {
                        if msg.to_lowercase().contains(mention) {
                            notify.event(
                                Event::ChatMention,
                                &format!("{nick} at #{channel} wrote: {msg}"),
                            );
                        }
                    } else if is_reconnect(line) {
                        // finish this message first: a mention may follow in it
                        debug!("irc: Twitch asked to reconnect");
                        reconnect = true;
                    } else if line.contains("Login authentication failed") {
                        anyhow::bail!("login authentication failed");
                    } else {
                        debug!("irc: {line}");
                    }
                }
                if reconnect {
                    return Ok(());
                }
            }
        }
    }
}

/// `:tmi.twitch.tv RECONNECT`: the server is about to close the connection for maintenance.
fn is_reconnect(line: &str) -> bool {
    line.split(' ').nth(1) == Some("RECONNECT") || line == "RECONNECT"
}

/// `:nick!nick@nick.tmi.twitch.tv PRIVMSG #chan :text` -> (nick, chan, text)
fn parse_privmsg(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.strip_prefix(':')?;
    let (prefix, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("PRIVMSG ")?;
    let (channel, text) = rest.split_once(" :")?;
    Some((
        prefix.split('!').next()?,
        channel.trim_start_matches('#'),
        text,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn privmsg() {
        assert_eq!(
            super::parse_privmsg(":bob!bob@bob.tmi.twitch.tv PRIVMSG #chan :hi @me"),
            Some(("bob", "chan", "hi @me"))
        );
        assert_eq!(super::parse_privmsg(":tmi.twitch.tv 001 me :Welcome"), None);
        assert!(super::is_reconnect(":tmi.twitch.tv RECONNECT"));
        assert!(!super::is_reconnect(
            ":bob!bob@bob.tmi.twitch.tv PRIVMSG #chan :RECONNECT"
        ));
    }
}
