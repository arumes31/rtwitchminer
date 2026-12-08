//! Drop campaigns, ported from upstream Campaign.py / Drop.py.

use chrono::{DateTime, Utc};
use serde_json::Value;

fn time(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
}

fn in_window(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> bool {
    let now = Utc::now();
    matches!((start, end), (Some(s), Some(e)) if s < now && now < e)
}

#[derive(Debug, Clone)]
pub struct Drop {
    pub id: String,
    pub name: String,
    pub benefit: String,
    pub minutes_required: i64,
    pub has_preconditions_met: Option<bool>,
    pub current_minutes_watched: i64,
    pub drop_instance_id: Option<String>,
    pub is_claimed: bool,
    pub is_claimable: bool,
    pub is_printable: bool,
    pub percentage_progress: i64,
    pub dt_match: bool,
}

fn percentage(a: i64, b: i64) -> i64 {
    if a == 0 || b == 0 {
        0
    } else {
        (a as f64 / b as f64 * 100.0) as i64
    }
}

impl Drop {
    pub fn from_json(v: &Value) -> Self {
        let mut benefits: Vec<String> = v["benefitEdges"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| b["benefit"]["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        benefits.sort();
        benefits.dedup();
        Drop {
            id: v["id"].as_str().unwrap_or_default().into(),
            name: v["name"].as_str().unwrap_or_default().into(),
            benefit: benefits.join(", "),
            minutes_required: v["requiredMinutesWatched"].as_i64().unwrap_or(0),
            has_preconditions_met: None,
            current_minutes_watched: 0,
            drop_instance_id: None,
            is_claimed: false,
            is_claimable: false,
            is_printable: false,
            percentage_progress: 0,
            dt_match: in_window(time(&v["startAt"]), time(&v["endAt"])),
        }
    }

    /// Applies the `self` block from the inventory.
    pub fn update(&mut self, progress: &Value) {
        self.has_preconditions_met = progress["hasPreconditionsMet"].as_bool();
        let watched = progress["currentMinutesWatched"].as_i64().unwrap_or(0);
        let pct = percentage(watched, self.minutes_required);
        let quarter = pct % 25 == 0;
        // print on each new quarter, or when a fresh drop starts counting
        self.is_printable = watched > self.current_minutes_watched
            && ((pct > self.percentage_progress && quarter && self.current_minutes_watched != 0)
                || (watched == 1 && self.current_minutes_watched == 0));
        self.current_minutes_watched = watched;
        self.drop_instance_id = progress["dropInstanceID"].as_str().map(String::from);
        self.is_claimed = progress["isClaimed"].as_bool().unwrap_or(false);
        self.is_claimable = !self.is_claimed && self.drop_instance_id.is_some();
        self.percentage_progress = pct;
    }

    pub fn progress_bar(&self) -> String {
        let p = (self.percentage_progress / 2).clamp(0, 50) as usize;
        format!(
            "|{}{}|\t{}% [{}/{}]",
            "█".repeat(p),
            " ".repeat(50 - p),
            self.percentage_progress,
            self.current_minutes_watched,
            self.minutes_required
        )
    }
}

impl std::fmt::Display for Drop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({}) {}/{} ({}%)",
            self.name,
            self.benefit,
            self.current_minutes_watched,
            self.minutes_required,
            self.percentage_progress
        )
    }
}

#[derive(Debug, Clone)]
pub struct Campaign {
    pub id: String,
    pub game: Value,
    pub name: String,
    pub dt_match: bool,
    pub drops: Vec<Drop>,
}

impl Campaign {
    pub fn from_json(v: &Value) -> Self {
        Campaign {
            id: v["id"].as_str().unwrap_or_default().into(),
            game: v["game"].clone(),
            name: v["name"].as_str().unwrap_or_default().into(),
            dt_match: in_window(time(&v["startAt"]), time(&v["endAt"])),
            drops: v["timeBasedDrops"]
                .as_array()
                .map(|a| a.iter().map(Drop::from_json).collect())
                .unwrap_or_default(),
        }
    }

    /// Keeps only drops that are active and not claimed yet.
    pub fn clear_drops(&mut self) {
        self.drops.retain(|d| d.dt_match && !d.is_claimed);
    }
}

impl std::fmt::Display for Campaign {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}, Game: {} - Drops: {} pcs.",
            self.name,
            self.game["displayName"].as_str().unwrap_or("?"),
            self.drops.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn drop_progress_and_claimable() {
        let mut d = Drop::from_json(&json!({
            "id": "d", "name": "Box", "requiredMinutesWatched": 60,
            "benefitEdges": [{"benefit": {"name": "Hat"}}, {"benefit": {"name": "Hat"}}],
            "startAt": "2000-01-01T00:00:00Z", "endAt": "2999-01-01T00:00:00.000Z"
        }));
        assert!(d.dt_match);
        assert_eq!(d.benefit, "Hat");
        d.update(&json!({"hasPreconditionsMet": true, "currentMinutesWatched": 1, "dropInstanceID": null, "isClaimed": false}));
        assert!(d.is_printable && !d.is_claimable);
        d.update(&json!({"hasPreconditionsMet": true, "currentMinutesWatched": 15, "dropInstanceID": null, "isClaimed": false}));
        assert!(d.is_printable); // 25%
        d.update(&json!({"hasPreconditionsMet": true, "currentMinutesWatched": 60, "dropInstanceID": "x", "isClaimed": false}));
        assert!(d.is_claimable);
        assert!(d.progress_bar().contains("100% [60/60]"));
    }
}
