mod analytics;
mod bet;
mod chat;
mod config;
mod drops;
mod miner;
mod notify;
mod pubsub;
mod streamer;
mod twitch;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tracing::{error, info};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt};

use crate::config::Config;
use crate::miner::{Miner, jitter};
use crate::streamer::Streamer;
use crate::twitch::Twitch;

struct TzTime(TimeZone);

impl FormatTime for TzTime {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        write!(
            w,
            "{}",
            self.0
                .to_datetime(Timestamp::now())
                .strftime("%d/%m/%y %H:%M:%S")
        )
    }
}

fn filter(level: &str) -> EnvFilter {
    EnvFilter::new(format!("warn,rtwitchminer={level}"))
}

fn init_logging(
    cfg: &Config,
    logs_dir: &PathBuf,
) -> Result<Option<tracing_appender::non_blocking::WorkerGuard>> {
    let tz = match &cfg.logger.time_zone {
        Some(name) => TimeZone::get(name).with_context(|| format!("invalid time_zone {name}"))?,
        None => TimeZone::UTC,
    };
    let console = fmt::layer()
        .with_timer(TzTime(tz.clone()))
        .with_target(false)
        .with_filter(filter(&cfg.logger.console_level));
    let (file, guard) = if cfg.logger.save {
        let appender = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix(cfg.username.as_str())
            .filename_suffix("log")
            .max_log_files(if cfg.logger.keep_days == 0 {
                usize::MAX
            } else {
                cfg.logger.keep_days
            })
            .build(logs_dir)
            .context("creating log file")?;
        let (writer, guard) = tracing_appender::non_blocking(appender);
        let layer = fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .with_timer(TzTime(tz))
            .with_target(false)
            .with_filter(filter(&cfg.logger.file_level));
        (Some(layer), Some(guard))
    } else {
        (None, None)
    };
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .init();
    Ok(guard)
}

/// Creates a directory that only this user can enter: the token, the logs (with other people's
/// chat messages) and the point history live in these. On Windows the inherited ACL stays.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // not fatal: some mounts (CIFS, other owner) refuse chmod
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            // no path here: CodeQL takes the cookies folder name for a secret being logged
            eprintln!("Cannot restrict a data folder (cookies, logs, analytics) to its owner: {e}");
        }
    }
    Ok(())
}

/// Retries a request three times with growing pauses; a final failure ends startup so the
/// restart policy tries again, instead of running with missing channels.
async fn retry<T, F: std::future::Future<Output = Result<T>>>(
    mut f: impl FnMut() -> F,
) -> Result<T> {
    let mut attempt = 0;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt < 3 => {
                attempt += 1;
                info!("{e:#}, retrying");
                tokio::time::sleep(std::time::Duration::from_secs(5 * attempt)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("RTM_CONFIG").ok())
        .unwrap_or_else(|| "config.toml".into());
    if path == "--version" || path == "-V" {
        println!("rtwitchminer {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let cfg = Config::load(&path)?;
    let logs_dir = PathBuf::from("logs");
    private_dir(&logs_dir)?;
    let _guard = init_logging(&cfg, &logs_dir)?;
    info!(
        "rtwitchminer {} starting for {}",
        env!("CARGO_PKG_VERSION"),
        cfg.username
    );

    let tw = Twitch::login(&cfg.username, &PathBuf::from("cookies")).await?;
    let started = Instant::now();

    let analytics = if cfg.analytics.enabled {
        Some(Arc::new(analytics::Analytics::new(
            PathBuf::from("analytics").join(&cfg.username),
        )?))
    } else {
        None
    };

    // dashboard first, so it is up during the slow streamer load
    if let Some(a) = analytics.clone() {
        let c = cfg.analytics.clone();
        let prefix = cfg.username.clone();
        tokio::spawn(async move {
            if let Err(e) = analytics::serve(
                a,
                &c.host,
                c.port,
                c.refresh,
                c.days_ago,
                PathBuf::from("logs"),
                prefix,
            )
            .await
            {
                error!("Analytics server stopped: {e:#}");
            }
        });
    }

    // config streamers first (order = priority), then followers
    let mut logins: Vec<String> = Vec::new();
    let mut push = |l: String| {
        let l = l.trim().to_lowercase();
        if !l.is_empty()
            && !cfg.blacklist.iter().any(|b| b.eq_ignore_ascii_case(&l))
            && !logins.contains(&l)
        {
            logins.push(l);
        }
    };
    cfg.streamers.iter().cloned().for_each(&mut push);
    if cfg.followers {
        let desc = cfg.followers_order == config::FollowersOrder::Desc;
        let f = retry(|| tw.followers(desc)).await?;
        info!("Load {} followers from your profile!", f.len());
        f.into_iter().for_each(&mut push);
    }

    info!(
        "Loading data for {} streamers. Please wait...",
        logins.len()
    );
    let mut streamers = Vec::new();
    for login in &logins {
        jitter(0.3, 0.7).await;
        // a failed request is not a missing channel
        match retry(|| tw.channel_id(login)).await? {
            Some(id) => streamers.push(Streamer::new(login, id, cfg.settings_for(login))),
            None => info!("Streamer {login} does not exist"),
        }
    }

    let claim_startup = cfg.claim_drops_startup;
    let m = Miner::new(cfg, tw, streamers, analytics.clone());
    if claim_startup {
        m.claim_all_drops_from_inventory().await;
    }

    // start mining right away; channels join as their context loads below
    if m.streamers
        .iter()
        .any(|s| s.lock().unwrap().settings.claim_drops)
    {
        tokio::spawn(m.clone().sync_campaigns());
    }
    tokio::spawn(m.clone().minute_watcher());
    tokio::spawn(m.clone().refresh_context());
    pubsub::start(m.clone());

    for i in 0..m.streamers.len() {
        jitter(0.3, 0.7).await;
        m.load_channel_points_context(i).await;
        m.check_streamer_online(i).await;
        m.toggle_chat(i);
    }
    info!("All {} streamers loaded", m.streamers.len());

    shutdown_signal().await;
    info!("Shutting down");
    m.report(started);
    if let Some(a) = &analytics {
        a.flush();
    }
    Ok(())
}
