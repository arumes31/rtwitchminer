//! Twitch HTTP side: login, GraphQL, the pages scraped for client version and spade URL.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use rand::RngExt;
use rand::distr::Alphanumeric;
use regex::Regex;
use serde_json::{Value, json};
use tracing::{debug, info, warn};

pub const CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa"; // TV client
pub const TV_UA: &str = "Mozilla/5.0 (Linux; Android 7.1; Smart Box C1) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/108.0.0.0 Safari/537.36";
const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:85.0) Gecko/20100101 Firefox/85.0";
const DEFAULT_CLIENT_VERSION: &str = "ef928475-9403-42f2-8a34-55784bd08e16";
const GQL_URL: &str = "https://gql.twitch.tv/gql";
const PAGE_CACHE: Duration = Duration::from_secs(3600);
/// After a failed page scrape, keep the old value this long before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(300);

/// Persisted GraphQL operation: (operationName, sha256Hash).
pub type Op = (&'static str, &'static str);

pub mod ops {
    use super::Op;
    pub const PLAYBACK_ACCESS_TOKEN: Op = (
        "PlaybackAccessToken",
        "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9",
    );
    pub const STREAM_INFO: Op = (
        "VideoPlayerStreamInfoOverlayChannel",
        "198492e0857f6aedead9665c81c5a06d67b25b58034649687124083ff288597d",
    );
    pub const CLAIM_COMMUNITY_POINTS: Op = (
        "ClaimCommunityPoints",
        "46aaeebe02c99afdf4fc97c7c0cba964124bf6b0af229395f1f6d1feed05b3d0",
    );
    pub const CLAIM_MOMENT: Op = (
        "CommunityMomentCallout_Claim",
        "e2d67415aead910f7f9ceb45a77b750a1e1d9622c936d832328a0689e054db62",
    );
    pub const CLAIM_DROP: Op = (
        "DropsPage_ClaimDropRewards",
        "a455deea71bdc9015b78eb49f4acfbce8baa7ccbedd28e549bb025bd0f751930",
    );
    pub const CHANNEL_POINTS_CONTEXT: Op = (
        "ChannelPointsContext",
        "7fe050e3761eb2cf258d70ee1a21cbd76fa8cf3d7e7b12fc437e7029d446b5e3",
    );
    pub const JOIN_RAID: Op = (
        "JoinRaid",
        "c6a332a86d1087fbbb1a8623aa01bd1313d2386e7c63be60fdb2d1901f01a4ae",
    );
    pub const INVENTORY: Op = (
        "Inventory",
        "d86775d0ef16a63a33ad52e80eaff963b2d5b72fada7c991504a57496e1d8e4b",
    );
    pub const MAKE_PREDICTION: Op = (
        "MakePrediction",
        "b44682ecc88358817009f20e69d75081b1e58825bb40aa53d5dbadcc17c881d8",
    );
    pub const DROPS_DASHBOARD: Op = (
        "ViewerDropsDashboard",
        "5a4da2ab3d5b47c9f9ce864e727b2cb346af1e3ea8b897fe8f704a97ff017619",
    );
    pub const DROP_CAMPAIGN_DETAILS: Op = (
        "DropCampaignDetails",
        "f6396f5ffdde867a8f6f6da18286e4baf02e5b98d14689a69b5af320a4c7b7b8",
    );
    pub const AVAILABLE_DROPS: Op = (
        "DropsHighlightService_AvailableDrops",
        "9a62a09bce5b53e26e64a671e530bc599cb6aab1e5ba3cbd5d85966d3940716f",
    );
    pub const GET_ID_FROM_LOGIN: Op = (
        "GetIDFromLogin",
        "94e82a7b1e3c21e186daa73ee2afc4b8f23bade1fbbff6fe8ac133f50a2f58ca",
    );
    pub const CHANNEL_FOLLOWS: Op = (
        "ChannelFollows",
        "eecf815273d3d949e5cf0085cc5084cd8a1b5b7b6f7990cf43cb0beadf546907",
    );
    pub const USER_POINTS_CONTRIBUTION: Op = (
        "UserPointsContribution",
        "23ff2c2d60708379131178742327ead913b93b1bd6f665517a6d9085b73f661f",
    );
    pub const CONTRIBUTE_GOAL: Op = (
        "ContributeCommunityPointsCommunityGoal",
        "5774f0ea5d89587d73021a2e03c3c44777d903840c608754a1be519f51e37bb6",
    );
}

pub fn op_body(op: Op, variables: Value) -> Value {
    json!({
        "operationName": op.0,
        "variables": variables,
        "extensions": {"persistedQuery": {"version": 1, "sha256Hash": op.1}},
    })
}

pub fn random_token(len: usize) -> String {
    rand::rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

pub fn hex_token(bytes: usize) -> String {
    let mut rng = rand::rng();
    (0..bytes)
        .map(|_| format!("{:02x}", rng.random::<u8>()))
        .collect()
}

#[derive(Default)]
struct Cached {
    value: String,
    at: Option<Instant>,
    failed_at: Option<Instant>,
}

pub struct Twitch {
    pub http: reqwest::Client,
    pub login: String,
    pub token: String,
    pub user_id: String,
    device_id: String,
    client_session: String,
    client_version: Mutex<Cached>,
    /// One refresh at a time; the other callers wait and reuse its result.
    version_refresh: tokio::sync::Mutex<()>,
    spade_url: Mutex<Cached>,
    build_id_re: Regex,
    settings_re: Regex,
    spade_re: Regex,
}

impl Twitch {
    pub async fn login(login: &str, cookies_dir: &Path) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .gzip(true)
            // also refuses a redirect from https to http
            .https_only(true)
            .build()?;
        let mut tw = Twitch {
            http,
            login: login.to_lowercase(),
            token: String::new(),
            user_id: String::new(),
            device_id: random_token(32),
            client_session: hex_token(16),
            client_version: Mutex::new(Cached {
                value: DEFAULT_CLIENT_VERSION.into(),
                ..Default::default()
            }),
            version_refresh: tokio::sync::Mutex::new(()),
            spade_url: Mutex::new(Cached::default()),
            build_id_re: Regex::new(r#"window\.__twilightBuildID\s*=\s*"([0-9a-fA-F-]{36})""#)?,
            settings_re: Regex::new(
                r"(https://static\.twitchcdn\.net/config/settings.*?js|https://assets\.twitch\.tv/config/settings.*?\.js)",
            )?,
            spade_re: Regex::new(r#""spade_url":"(.*?)""#)?,
        };

        crate::private_dir(cookies_dir)?;
        let file = cookies_dir.join(format!("{}.json", tw.login));
        match load_token(&file) {
            Some(t) => {
                // network errors pass through unchanged so a restart retries with the same token
                tw.user_id = tw.validate(&t).await?;
                tw.token = t;
            }
            None => {
                let t = tw.device_flow().await?;
                // check the account before saving, so a token for someone else never lands in this file
                tw.user_id = tw.validate(&t).await?;
                save_token(&file, &t)?;
                info!("Saved auth token to {}", file.display());
                tw.token = t;
            }
        }
        Ok(tw)
    }

    /// Checks the token with Twitch and that it belongs to the configured login; returns the user id.
    async fn validate(&self, token: &str) -> Result<String> {
        let resp = self
            .http
            .get("https://id.twitch.tv/oauth2/validate")
            .header("Authorization", format!("OAuth {token}"))
            .send()
            .await?;
        if resp.status().as_u16() == 401 {
            bail!(
                "token is invalid or expired; delete cookies/{}.json and log in again",
                self.login
            );
        }
        let v: Value = resp.error_for_status()?.json().await?;
        let login = v["login"].as_str().unwrap_or_default();
        if !login.eq_ignore_ascii_case(&self.login) {
            bail!(
                "the token belongs to '{login}', not '{0}'; delete cookies/{0}.json and log in as {0}",
                self.login
            );
        }
        v["user_id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("no user_id in token validation"))
    }

    async fn device_flow(&self) -> Result<String> {
        info!("You'll have to login to Twitch! Trying the TV login method..");
        let scopes =
            "channel_read chat:read user_blocks_edit user_blocks_read user_follows_edit user_read";
        let r: Value = self
            .oauth(
                "https://id.twitch.tv/oauth2/device",
                &[("client_id", CLIENT_ID), ("scopes", scopes)],
            )
            .await?
            .error_for_status()?
            .json()
            .await?;
        let user_code = r["user_code"]
            .as_str()
            // the response is not printed: it can hold the device code
            .ok_or_else(|| anyhow!("no user_code in the device login response"))?;
        let device_code = r["device_code"].as_str().unwrap_or_default().to_string();
        let interval = r["interval"].as_u64().unwrap_or(5);
        let expires = r["expires_in"].as_u64().unwrap_or(1800);
        info!("Open https://www.twitch.tv/activate and enter this code: {user_code}");
        info!("Hurry up! It will expire in {} minutes!", expires / 60);

        let deadline = Instant::now() + Duration::from_secs(expires);
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            let resp = self
                .oauth(
                    "https://id.twitch.tv/oauth2/token",
                    &[
                        ("client_id", CLIENT_ID),
                        ("device_code", &device_code),
                        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ],
                )
                .await?;
            // 400 means the code has not been entered yet
            if !resp.status().is_success() {
                continue;
            }
            let v: Value = resp.json().await?;
            if let Some(t) = v["access_token"].as_str() {
                return Ok(t.to_string());
            }
            // the response is not printed: it can hold tokens
            bail!("token response without access_token");
        }
        bail!("login code expired, restart to try again")
    }

    async fn oauth(&self, url: &str, form: &[(&str, &str)]) -> Result<reqwest::Response> {
        Ok(self
            .http
            .post(url)
            .form(form)
            .header("Client-Id", CLIENT_ID)
            .header("X-Device-Id", &self.device_id)
            .header("User-Agent", TV_UA)
            .header("Origin", "https://android.tv.twitch.tv")
            .header("Referer", "https://android.tv.twitch.tv/")
            .header("Accept", "application/json")
            .send()
            .await?)
    }

    /// Posts one operation (object) or a batch (array). Errors are logged and returned as `Null`.
    pub async fn gql_raw(&self, body: &Value) -> Value {
        let name = body["operationName"]
            .as_str()
            .unwrap_or("batch")
            .to_string();
        let version = self.client_version().await;
        let res = async {
            let resp = self
                .http
                .post(GQL_URL)
                .json(body)
                .header("Authorization", format!("OAuth {}", self.token))
                .header("Client-Id", CLIENT_ID)
                .header("Client-Session-Id", &self.client_session)
                .header("Client-Version", version)
                .header("User-Agent", TV_UA)
                .header("X-Device-Id", &self.device_id)
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            debug!("GQL {name}: {status} {}", truncate(&text, 2000));
            anyhow::Ok(serde_json::from_str::<Value>(&text)?)
        }
        .await;
        res.unwrap_or_else(|e| {
            warn!("Error with GQL operation {name}: {e:#}");
            Value::Null
        })
    }

    pub async fn gql(&self, op: Op, variables: Value) -> Value {
        self.gql_raw(&op_body(op, variables)).await
    }

    /// Twitch rejects stale client versions, so read the current build id from the home page (hourly).
    async fn client_version(&self) -> String {
        if let Some(Some(v)) = cached(&self.client_version) {
            return v;
        }
        let _refresh = self.version_refresh.lock().await;
        if let Some(Some(v)) = cached(&self.client_version) {
            return v;
        }
        let found = async {
            let html = self
                .http
                .get("https://www.twitch.tv")
                .send()
                .await?
                .text()
                .await?;
            anyhow::Ok(self.build_id_re.captures(&html).map(|c| c[1].to_string()))
        }
        .await;
        let mut c = self.client_version.lock().unwrap();
        match found {
            Ok(Some(v)) => {
                c.value = v;
                c.at = Some(Instant::now());
                c.failed_at = None;
            }
            failed => {
                match failed {
                    Ok(_) => debug!("client version: no build id on home page"),
                    Err(e) => debug!("client version: {e:#}"),
                }
                c.failed_at = Some(Instant::now());
            }
        }
        c.value.clone()
    }

    /// The minute-watched endpoint comes from the settings JS linked on a channel page (hourly).
    pub async fn spade_url(&self, channel_login: &str) -> Option<String> {
        if let Some(v) = cached(&self.spade_url) {
            return v;
        }
        let found = async {
            let page = self
                .http
                .get(format!("https://www.twitch.tv/{channel_login}"))
                .header("User-Agent", BROWSER_UA)
                .send()
                .await?
                .text()
                .await?;
            let settings = self
                .settings_re
                .captures(&page)
                .ok_or_else(|| anyhow!("no settings js on channel page"))?[1]
                .to_string();
            let js = self
                .http
                .get(settings)
                .header("User-Agent", BROWSER_UA)
                .send()
                .await?
                .text()
                .await?;
            // the watch event carries the user id: never send it over plain HTTP
            let spade = self
                .spade_re
                .captures(&js)
                .map(|c| c[1].to_string())
                .filter(|u| u.starts_with("https://"))
                .ok_or_else(|| anyhow!("no https spade_url in settings js"))?;
            anyhow::Ok(spade)
        }
        .await;
        match found {
            Ok(v) => {
                let mut c = self.spade_url.lock().unwrap();
                c.value = v.clone();
                c.at = Some(Instant::now());
                c.failed_at = None;
                Some(v)
            }
            Err(e) => {
                warn!("Something went wrong during extraction of 'spade_url': {e:#}");
                let mut c = self.spade_url.lock().unwrap();
                c.failed_at = Some(Instant::now());
                (!c.value.is_empty()).then(|| c.value.clone())
            }
        }
    }

    /// Ok(None) when the channel does not exist, Err when the request failed.
    pub async fn channel_id(&self, login: &str) -> Result<Option<String>> {
        let r = self
            .gql(ops::GET_ID_FROM_LOGIN, json!({"login": login}))
            .await;
        if !r["data"].is_object() {
            bail!("cannot look up {login}");
        }
        Ok(r["data"]["user"]["id"].as_str().map(String::from))
    }

    /// All followed channels; Err when a page fails, so a partial list is never used.
    pub async fn followers(&self, desc: bool) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        loop {
            let r = self
                .gql(
                    ops::CHANNEL_FOLLOWS,
                    json!({"limit": 100, "order": if desc {"DESC"} else {"ASC"}, "cursor": cursor}),
                )
                .await;
            let follows = &r["data"]["user"]["follows"];
            let Some(edges) = follows["edges"].as_array() else {
                bail!("cannot load followed channels");
            };
            for e in edges {
                if let Some(l) = e["node"]["login"].as_str() {
                    out.push(l.to_lowercase());
                }
                cursor = e["cursor"].as_str().unwrap_or_default().to_string();
            }
            if follows["pageInfo"]["hasNextPage"].as_bool() != Some(true) || edges.is_empty() {
                return Ok(out);
            }
        }
    }

    /// Simulates a viewer: playback token, playlist, lowest quality segment HEAD, then the spade event.
    /// Returns Ok(true) when Twitch accepted the minute-watched event.
    pub async fn send_minute_watched(&self, login: &str, payload: &str) -> Result<bool> {
        let r = self
            .gql(
                ops::PLAYBACK_ACCESS_TOKEN,
                json!({"login": login, "isLive": true, "isVod": false, "vodID": "", "playerType": "site", "platform": "web"}),
            )
            .await;
        let tok = &r["data"]["streamPlaybackAccessToken"];
        let (Some(sig), Some(value)) = (tok["signature"].as_str(), tok["value"].as_str()) else {
            bail!(
                "missing playback token for {login}: {}",
                truncate(&r.to_string(), 300)
            );
        };
        let master = self
            .http
            .get(format!(
                "https://usher.ttvnw.net/api/channel/hls/{login}.m3u8"
            ))
            .query(&[("sig", sig), ("token", value)])
            .header("User-Agent", TV_UA)
            .send()
            .await?;
        if !master.status().is_success() {
            return Ok(false);
        }
        let master = master.text().await?;
        let Some(variant) = last_url(&master) else {
            return Ok(false);
        };
        let list = self
            .http
            .get(variant)
            .header("User-Agent", TV_UA)
            .send()
            .await?;
        if !list.status().is_success() {
            return Ok(false);
        }
        let list = list.text().await?;
        let Some(segment) = last_url(&list) else {
            return Ok(false);
        };
        let head = self
            .http
            .head(segment)
            .header("User-Agent", TV_UA)
            .send()
            .await?;
        if !head.status().is_success() {
            return Ok(false);
        }

        let Some(spade) = self.spade_url(login).await else {
            return Ok(false);
        };
        let resp = self
            .http
            .post(&spade)
            .form(&[("data", payload)])
            .header("User-Agent", TV_UA)
            .send()
            .await
            .map_err(|e| {
                if e.is_connect() {
                    anyhow!(
                        "{e:#} (cannot reach {spade}: a DNS blocklist or firewall may block it)"
                    )
                } else {
                    anyhow!(e)
                }
            })?;
        Ok(resp.status().as_u16() == 204)
    }
}

/// Some(value) while the cache is fresh or a failed refresh is backing off (value None if never
/// found); None means fetch now.
fn cached(c: &Mutex<Cached>) -> Option<Option<String>> {
    let c = c.lock().unwrap();
    let hold = c.at.is_some_and(|t| t.elapsed() < PAGE_CACHE)
        || c.failed_at.is_some_and(|t| t.elapsed() < RETRY_AFTER);
    hold.then(|| (!c.value.is_empty()).then(|| c.value.clone()))
}

/// The last line of a playlist that is an https URL (the lowest quality / newest segment).
fn last_url(playlist: &str) -> Option<String> {
    playlist
        .lines()
        .map(str::trim)
        .rfind(|l| l.starts_with("https://"))
        .map(String::from)
}

pub fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn load_token(file: &PathBuf) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    v["auth-token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(String::from)
}

fn save_token(file: &PathBuf, token: &str) -> Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600); // a new file is never readable by others, not even briefly
    }
    let mut f = opts.open(file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // a file that already existed keeps its mode: narrow it before the token goes in
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(serde_json::to_string_pretty(&json!({"auth-token": token}))?.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn token_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let file = std::env::temp_dir().join(format!("rtm-token-{}.json", std::process::id()));
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_token(&file, "t").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load_token(&file).as_deref(), Some("t"));
        std::fs::remove_file(file).ok();
    }

    #[test]
    fn playlist_last_url_skips_tags() {
        let p = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a/high.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2\nhttps://a/low.m3u8\n";
        assert_eq!(last_url(p).as_deref(), Some("https://a/low.m3u8"));
        assert_eq!(last_url("#EXTM3U\nhttp://a/plain.m3u8\n"), None);
    }

    #[test]
    fn cache_backs_off_after_failure() {
        let c = Mutex::new(Cached::default());
        assert_eq!(cached(&c), None); // never fetched: fetch now
        c.lock().unwrap().failed_at = Some(Instant::now());
        assert_eq!(cached(&c), Some(None)); // failed, nothing known: wait, no value
        c.lock().unwrap().value = "v".into();
        assert_eq!(cached(&c), Some(Some("v".into())));
        // backoff over (skipped on a monotonic clock too young to go back that far)
        if let Some(t) = Instant::now().checked_sub(RETRY_AFTER * 2) {
            c.lock().unwrap().failed_at = Some(t);
            assert_eq!(cached(&c), None);
        }
    }

    #[test]
    fn op_body_shape() {
        let b = op_body(ops::JOIN_RAID, json!({"input": {"raidID": "x"}}));
        assert_eq!(b["operationName"], "JoinRaid");
        assert_eq!(b["extensions"]["persistedQuery"]["version"], 1);
    }
}
