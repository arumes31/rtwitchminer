//! Chat presence: joins a channel's IRC chat (over TLS WebSocket) to count as a viewer and report mentions.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::config::Event;
use crate::notify::Notifier;

const URL: &str = "wss://irc-ws.chat.twitch.tv:443";

pub fn spawn(
    user: String,
    token: String,
    channel: String,
    mention: String,
    notify: Arc<Notifier>,
) -> AbortHandle {
    tokio::spawn(async move {
        loop {
            if let Err(e) = run(&user, &token, &channel, &mention.to_lowercase(), &notify).await {
                warn!("IRC chat {channel}: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    })
    .abort_handle()
}

async fn run(
    user: &str,
    token: &str,
    channel: &str,
    mention: &str,
    notify: &Notifier,
) -> anyhow::Result<()> {
    let (ws, _) = tokio_tungstenite::connect_async(URL).await?;
    let (mut tx, mut rx) = ws.split();
    for line in [
        format!("PASS oauth:{token}"),
        format!("NICK {user}"),
        format!("JOIN #{channel}"),
    ] {
        tx.send(Message::Text(line.into())).await?;
    }
    loop {
        // Twitch PINGs about every 5 minutes; silence means a dead connection
        let msg = match tokio::time::timeout(Duration::from_secs(6 * 60), rx.next()).await {
            Err(_) => anyhow::bail!("no message for 6 minutes"),
            Ok(None) => anyhow::bail!("connection closed"),
            Ok(Some(msg)) => msg,
        };
        let Message::Text(text) = msg? else { continue };
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("PING") {
                tx.send(Message::Text(format!("PONG{rest}").into())).await?;
            } else if let Some((nick, msg)) = parse_privmsg(line) {
                if msg.to_lowercase().contains(mention) {
                    notify.event(
                        Event::ChatMention,
                        &format!("{nick} at #{channel} wrote: {msg}"),
                    );
                }
            } else if line.contains("Login authentication failed") {
                anyhow::bail!("login authentication failed");
            } else {
                debug!("irc {channel}: {line}");
            }
        }
    }
}

/// `:nick!nick@nick.tmi.twitch.tv PRIVMSG #chan :text` -> (nick, text)
fn parse_privmsg(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix(':')?;
    let (prefix, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("PRIVMSG ")?;
    let (_, text) = rest.split_once(" :")?;
    Some((prefix.split('!').next()?, text))
}

#[cfg(test)]
mod tests {
    #[test]
    fn privmsg() {
        assert_eq!(
            super::parse_privmsg(":bob!bob@bob.tmi.twitch.tv PRIVMSG #chan :hi @me"),
            Some(("bob", "hi @me"))
        );
        assert_eq!(super::parse_privmsg(":tmi.twitch.tv 001 me :Welcome"), None);
    }
}
