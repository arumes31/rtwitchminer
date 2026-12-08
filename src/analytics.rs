//! Per-streamer point history in `analytics/<user>/<streamer>.json` (upstream format) and the dashboard server.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::Result;
use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::{info, warn};

enum Job {
    Write(String, &'static str, Value),
    /// Answered once everything queued before it is on disk.
    Flush(std::sync::mpsc::SyncSender<()>),
}

pub struct Analytics {
    dir: PathBuf,
    write_lock: Mutex<()>,
    /// Set by `start_writer`: writes then go, in call order, to one background thread.
    writer: OnceLock<Sender<Job>>,
    summary_cache: Mutex<HashMap<String, (SystemTime, u64, i64, i64)>>,
}

fn now_ms() -> i64 {
    // upstream truncates to whole seconds
    Timestamp::now().as_second() * 1000
}

/// Loads a streamer file. Unreadable files are an error (never overwritten); a corrupt file is
/// moved aside first, and only a successful move lets the write start fresh.
fn load(path: &Path) -> Result<Value> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(e.into()),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) if v.is_object() => Ok(v),
        _ => {
            let aside =
                path.with_extension(format!("json.corrupt-{}", Timestamp::now().as_second()));
            std::fs::rename(path, &aside)?;
            warn!(
                "{} is not valid JSON, moved to {}",
                path.display(),
                aside.display()
            );
            Ok(json!({}))
        }
    }
}

impl Analytics {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            write_lock: Mutex::new(()),
            writer: OnceLock::new(),
            summary_cache: Mutex::new(HashMap::new()),
        })
    }

    /// Moves file writes off the async threads. A single thread keeps them in order; the
    /// timestamps are taken when an event is recorded, not when it is written.
    pub fn start_writer(self: &Arc<Self>) {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let a = self.clone();
        std::thread::spawn(move || {
            for job in rx {
                match job {
                    Job::Write(streamer, key, item) => a.append(&streamer, key, item),
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        let _ = self.writer.set(tx);
    }

    /// Waits (up to 5 s) until queued writes are on disk; call before exiting.
    pub fn flush(&self) {
        if let Some(tx) = self.writer.get() {
            let (done, wait) = std::sync::mpsc::sync_channel(1);
            if tx.send(Job::Flush(done)).is_ok() {
                let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
            }
        }
    }

    fn record(&self, streamer: &str, key: &'static str, item: Value) {
        match self.writer.get() {
            Some(tx) => {
                let _ = tx.send(Job::Write(streamer.to_string(), key, item));
            }
            None => self.append(streamer, key, item),
        }
    }

    fn append(&self, streamer: &str, key: &str, item: Value) {
        let path = self.dir.join(format!("{streamer}.json"));
        let _guard = self.write_lock.lock().unwrap();
        let res = load(&path).and_then(|mut data| {
            match data[key].as_array_mut() {
                Some(arr) => arr.push(item),
                None => data[key] = json!([item]),
            }
            let tmp = path.with_extension("json.temp");
            std::fs::write(&tmp, serde_json::to_vec(&data)?)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        });
        if let Err(e) = res {
            warn!("Cannot write {}: {e:#}", path.display());
        }
    }

    /// Records the balance; `reason` like `WATCH_STREAK` becomes `Watch Streak`.
    pub fn series(&self, streamer: &str, points: i64, reason: &str) {
        self.record(
            streamer,
            "series",
            json!({"x": now_ms(), "y": points, "z": title_case(reason)}),
        );
    }

    pub fn annotation(&self, streamer: &str, event_type: &str, text: &str) {
        let color = match event_type.to_uppercase().as_str() {
            "WATCH_STREAK" => "#45c1ff",
            "PREDICTION_MADE" => "#ffe045",
            "WIN" => "#36b535",
            "LOSE" => "#ff4545",
            _ => return,
        };
        self.record(
            streamer,
            "annotations",
            json!({"borderColor": color, "label": {"style": {"color": "#000", "background": color}, "text": text}, "x": now_ms()}),
        );
    }

    fn streamer_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter(|e| e.path().is_file())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.ends_with(".json"))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// (last points, last activity) per file, cached by mtime and size so the list stays cheap.
    fn summary(&self, name: &str) -> (i64, i64) {
        let path = self.dir.join(name);
        let Ok(meta) = std::fs::metadata(&path) else {
            return (0, 0);
        };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if let Some(&(t, len, p, a)) = self.summary_cache.lock().unwrap().get(name)
            && t == mtime
            && len == meta.len()
        {
            return (p, a);
        }
        let data: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let last = data["series"]
            .as_array()
            .and_then(|s| s.last())
            .cloned()
            .unwrap_or(Value::Null);
        let (p, a) = (
            last["y"].as_i64().unwrap_or(0),
            last["x"].as_i64().unwrap_or(0),
        );
        self.summary_cache
            .lock()
            .unwrap()
            .insert(name.to_string(), (mtime, meta.len(), p, a));
        (p, a)
    }
}

fn title_case(reason: &str) -> String {
    reason
        .replace('_', " ")
        .split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn day_ms(date: Option<&str>, end_of_day: bool) -> Option<i64> {
    let d: Date = date?.parse().ok()?;
    let t = if end_of_day {
        d.at(23, 59, 59, 0)
    } else {
        d.at(0, 0, 0, 0)
    };
    Some(TimeZone::UTC.to_timestamp(t).ok()?.as_millisecond())
}

/// Filters a streamer file to [start, end]. With no points in range, draws a flat "No Stream" line
/// at the last balance before the range, like upstream.
/// `start` and `end` are epoch milliseconds; open ends mean "from the beginning" and "now".
pub fn filter_data(mut data: Value, start: Option<i64>, end: Option<i64>) -> Value {
    let start = start.unwrap_or(0);
    let end = end.unwrap_or_else(|| Timestamp::now().as_millisecond());
    let all: Vec<Value> = data["series"].as_array().cloned().unwrap_or_default();
    let x = |v: &Value| v["x"].as_i64().unwrap_or(0);
    let y = |v: &Value| v["y"].as_i64().unwrap_or(0);

    let mut series: Vec<Value> = all
        .iter()
        .filter(|v| (start..=end).contains(&x(v)))
        .cloned()
        .collect();
    // the balance just before the range, so gains of its first event can be counted
    let previous = all
        .iter()
        .filter(|v| x(v) < start)
        .max_by_key(|v| (x(v), y(v)))
        .map(y);
    series.sort_by_key(|v| (x(v), y(v)));
    if series.is_empty()
        && let Some(last) = all
            .iter()
            .filter(|v| x(v) <= start)
            .max_by_key(|v| (x(v), y(v)))
    {
        let b = y(last);
        series = vec![
            json!({"x": start, "y": b, "z": "No Stream"}),
            json!({"x": end, "y": b, "z": "No Stream"}),
        ];
    }
    let mut ann: Vec<Value> = data["annotations"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|v| (start..=end).contains(&x(v)))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    ann.sort_by_key(|v| x(v));
    data["series"] = json!(series);
    data["annotations"] = json!(ann);
    data["previous"] = json!(previous);
    data
}

// ---------- HTTP server ----------

struct Web {
    analytics: Arc<Analytics>,
    logs_dir: PathBuf,
    log_prefix: String,
    refresh_ms: u64,
    days_ago: u64,
}

const CHARTS_HTML: &str = include_str!("../assets/charts.html");

fn asset(name: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match name {
        "script.js" => ("text/javascript", include_bytes!("../assets/script.js")),
        "style.css" => ("text/css", include_bytes!("../assets/style.css")),
        "apexcharts.min.js" => (
            "text/javascript",
            include_bytes!("../assets/vendor/apexcharts.min.js"),
        ),
        _ => return None,
    })
}

pub async fn serve(
    analytics: Arc<Analytics>,
    host: &str,
    port: u16,
    refresh_min: u64,
    days_ago: u64,
    logs_dir: PathBuf,
    log_prefix: String,
) -> Result<()> {
    let state = Arc::new(Web {
        analytics,
        logs_dir,
        log_prefix,
        refresh_ms: refresh_min * 60_000,
        days_ago: days_ago.min(365 * 15),
    });
    let app = Router::new()
        .route("/", get(index))
        .route("/assets/{file}", get(static_file))
        .route("/streamers", get(streamers))
        .route("/json/{streamer}", get(streamer_json))
        .route("/log", get(log_tail))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    info!("Analytics running on http://{host}:{port}/");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index(State(w): State<Arc<Web>>) -> Html<String> {
    Html(
        CHARTS_HTML
            .replace("{{ refresh }}", &w.refresh_ms.to_string())
            .replace("{{ daysAgo }}", &w.days_ago.to_string()),
    )
}

async fn static_file(UrlPath(file): UrlPath<String>) -> Response {
    match asset(&file) {
        Some((mime, body)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "max-age=86400"),
            ],
            body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn streamers(State(w): State<Arc<Web>>) -> Response {
    let a = w.analytics.clone();
    let list = tokio::task::spawn_blocking(move || {
        a.streamer_files()
            .into_iter()
            .map(|name| {
                let (points, last) = a.summary(&name);
                json!({"name": name, "points": points, "last_activity": last})
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    axum::Json(list).into_response()
}

#[derive(Deserialize)]
struct Range {
    /// Range bounds in epoch ms, as the browser computes them in its own time zone.
    from: Option<i64>,
    to: Option<i64>,
    /// Upstream's UTC day bounds, still accepted.
    #[serde(rename = "startDate")]
    start: Option<String>,
    #[serde(rename = "endDate")]
    end: Option<String>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
        && !name.contains("..")
}

async fn streamer_json(
    State(w): State<Arc<Web>>,
    UrlPath(streamer): UrlPath<String>,
    Query(r): Query<Range>,
) -> Response {
    let name = if streamer.ends_with(".json") {
        streamer
    } else {
        format!("{streamer}.json")
    };
    if !valid_name(&name) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "invalid name"})),
        )
            .into_response();
    }
    let path = w.analytics.dir.join(&name);
    let res = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, String)> {
        let text = std::fs::read_to_string(&path)
            .map_err(|_| (StatusCode::NOT_FOUND, format!("File '{name}' not found.")))?;
        let data: Value = serde_json::from_str(&text).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Error decoding JSON in file '{name}': {e}"),
            )
        })?;
        let start = r.from.or_else(|| day_ms(r.start.as_deref(), false));
        let end = r.to.or_else(|| day_ms(r.end.as_deref(), true));
        Ok(filter_data(data, start, end))
    })
    .await
    .unwrap_or_else(|e| Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())));
    match res {
        Ok(v) => axum::Json(v).into_response(),
        Err((code, msg)) => (code, axum::Json(json!({"error": msg}))).into_response(),
    }
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(rename = "lastIndex")]
    last_index: Option<u64>,
}

const LOG_FIRST_CHUNK: u64 = 64 * 1024;

/// Sends log bytes after `lastIndex` (a byte offset) and the next offset in `X-Log-Offset`.
/// The first call only gets the tail, not the whole file.
async fn log_tail(State(w): State<Arc<Web>>, Query(q): Query<LogQuery>) -> Response {
    let dir = w.logs_dir.clone();
    let prefix = w.log_prefix.clone();
    let res = tokio::task::spawn_blocking(move || -> std::io::Result<(Vec<u8>, u64)> {
        let newest = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .max_by_key(|e| {
                e.metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH)
            })
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no log file"))?;
        let mut f = std::fs::File::open(newest.path())?;
        let len = f.metadata()?.len();
        let from = match q.last_index {
            Some(i) if i > 0 && i <= len => i,
            _ => len.saturating_sub(LOG_FIRST_CHUNK),
        };
        f.seek(SeekFrom::Start(from))?;
        let mut buf = Vec::new();
        f.take(4 * 1024 * 1024).read_to_end(&mut buf)?;
        // end on a line boundary, so no line or multi-byte character is split between polls
        if let Some(p) = buf.iter().rposition(|&b| b == b'\n') {
            buf.truncate(p + 1);
        }
        Ok((buf, from))
    })
    .await;
    match res {
        Ok(Ok((buf, from))) => {
            let next = from + buf.len() as u64;
            (
                [
                    (
                        header::CONTENT_TYPE,
                        "text/plain; charset=utf-8".to_string(),
                    ),
                    (
                        header::HeaderName::from_static("x-log-offset"),
                        next.to_string(),
                    ),
                ],
                String::from_utf8_lossy(&buf).into_owned(),
            )
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "Log file not found.").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_case_reason() {
        assert_eq!(title_case("WATCH_STREAK"), "Watch Streak");
        assert_eq!(title_case("Spent"), "Spent");
    }

    #[test]
    fn filter_range_and_no_stream_fallback() {
        let day = day_ms(Some("2026-01-10"), false).unwrap();
        let data = json!({"series": [
            {"x": day - 1000, "y": 5, "z": "Watch"},
            {"x": day + 2000, "y": 9, "z": "Watch"},
            {"x": day + 1000, "y": 7, "z": "Claim"}
        ], "annotations": [{"x": day + 5, "label": {}}, {"x": day - 5, "label": {}}]});
        let f = filter_data(
            data.clone(),
            day_ms(Some("2026-01-10"), false),
            day_ms(Some("2026-01-10"), true),
        );
        let ys: Vec<i64> = f["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["y"].as_i64().unwrap())
            .collect();
        assert_eq!(ys, vec![7, 9]);
        assert_eq!(f["previous"], 5);
        assert_eq!(f["annotations"].as_array().unwrap().len(), 1);

        let f = filter_data(
            data.clone(),
            day_ms(Some("2026-02-01"), false),
            day_ms(Some("2026-02-02"), true),
        );
        let s = f["series"].as_array().unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0]["y"], 9);
        assert_eq!(s[0]["z"], "No Stream");

        let f = filter_data(
            data,
            day_ms(Some("2025-01-01"), false),
            day_ms(Some("2025-01-02"), true),
        );
        assert!(f["series"].as_array().unwrap().is_empty());
    }

    #[test]
    fn writer_thread_keeps_order_and_flushes() {
        let dir = std::env::temp_dir().join(format!("rtm-writer-{}", std::process::id()));
        let a = Arc::new(Analytics::new(dir.clone()).unwrap());
        a.start_writer();
        for p in 1..=20 {
            a.series("w", p, "WATCH");
        }
        a.flush();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("w.json")).unwrap()).unwrap();
        let ys: Vec<i64> = v["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["y"].as_i64().unwrap())
            .collect();
        assert_eq!(ys, (1..=20).collect::<Vec<_>>());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn append_and_recover_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("rtm-test-{}", std::process::id()));
        let a = Analytics::new(dir.clone()).unwrap();
        std::fs::write(dir.join("s.json"), "").unwrap();
        a.series("s", 10, "WATCH");
        a.annotation("s", "WIN", "won");
        a.annotation("s", "OTHER", "ignored");
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("s.json")).unwrap()).unwrap();
        assert_eq!(v["series"][0]["z"], "Watch");
        assert_eq!(v["annotations"].as_array().unwrap().len(), 1);
        assert_eq!(a.summary("s.json").0, 10);

        std::fs::write(dir.join("c.json"), "{broken").unwrap();
        a.series("c", 1, "CLAIM");
        assert!(std::fs::read_dir(&dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("c.json.corrupt-")
        }));
        assert!(!valid_name("../x.json"));
        std::fs::remove_dir_all(dir).ok();
    }
}
