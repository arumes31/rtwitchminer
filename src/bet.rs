//! Prediction maths, ported from upstream Bet.py.

use rand::RngExt;
use serde_json::Value;

use crate::config::{BetSettings, Condition, OutcomeKey, Strategy};

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub id: String,
    pub title: String,
    pub color: String,
    pub total_users: i64,
    pub total_points: i64,
    pub top_points: i64,
    pub percentage_users: f64,
    pub odds: f64,
    pub odds_percentage: f64,
}

impl Outcome {
    fn get(&self, key: OutcomeKey) -> f64 {
        match key {
            OutcomeKey::PercentageUsers => self.percentage_users,
            OutcomeKey::OddsPercentage => self.odds_percentage,
            OutcomeKey::Odds => self.odds,
            OutcomeKey::TopPoints => self.top_points as f64,
            OutcomeKey::TotalUsers | OutcomeKey::DecisionUsers => self.total_users as f64,
            OutcomeKey::TotalPoints | OutcomeKey::DecisionPoints => self.total_points as f64,
        }
    }
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({}), Points: {}, Users: {} ({}%), Odds: {} ({}%)",
            self.title,
            self.color,
            millify(self.total_points),
            millify(self.total_users),
            self.percentage_users,
            self.odds,
            self.odds_percentage
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct Decision {
    pub choice: usize,
    pub amount: i64,
    pub id: String,
}

#[derive(Debug, Clone)]
pub struct Bet {
    pub outcomes: Vec<Outcome>,
    pub decision: Option<Decision>,
    pub settings: BetSettings,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

impl Bet {
    pub fn new(outcomes: &Value, settings: BetSettings) -> Self {
        let list = outcomes
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|o| Outcome {
                        id: o["id"].as_str().unwrap_or_default().into(),
                        title: o["title"].as_str().unwrap_or_default().into(),
                        color: o["color"].as_str().unwrap_or_default().into(),
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut bet = Bet {
            outcomes: list,
            decision: None,
            settings,
        };
        bet.update_outcomes(outcomes);
        bet
    }

    /// Updates totals from a pubsub `outcomes` array and recomputes percentages and odds.
    pub fn update_outcomes(&mut self, outcomes: &Value) {
        if let Some(arr) = outcomes.as_array() {
            for (o, src) in self.outcomes.iter_mut().zip(arr) {
                o.total_users = src["total_users"].as_i64().unwrap_or(0);
                o.total_points = src["total_points"].as_i64().unwrap_or(0);
                if let Some(top) = src["top_predictors"]
                    .as_array()
                    .and_then(|t| t.iter().filter_map(|p| p["points"].as_i64()).max())
                {
                    o.top_points = top;
                }
            }
        }
        let total_users: i64 = self.outcomes.iter().map(|o| o.total_users).sum();
        let total_points: i64 = self.outcomes.iter().map(|o| o.total_points).sum();
        if total_users > 0 && total_points > 0 {
            for o in &mut self.outcomes {
                o.percentage_users = round2(100.0 * o.total_users as f64 / total_users as f64);
                o.odds = if o.total_points == 0 {
                    0.0
                } else {
                    round2(total_points as f64 / o.total_points as f64)
                };
                o.odds_percentage = if o.odds == 0.0 {
                    0.0
                } else {
                    round2(100.0 / o.odds)
                };
            }
        }
    }

    fn largest(&self, key: OutcomeKey) -> usize {
        let mut largest = 0;
        for (i, o) in self.outcomes.iter().enumerate() {
            if o.get(key) > self.outcomes[largest].get(key) {
                largest = i;
            }
        }
        largest
    }

    pub fn calculate(&mut self, balance: i64) -> Option<Decision> {
        if self.outcomes.is_empty() {
            return None;
        }
        let number = |n: usize| if self.outcomes.len() > n { n } else { 0 };
        let choice = match self.settings.strategy {
            Strategy::MostVoted => self.largest(OutcomeKey::TotalUsers),
            Strategy::HighOdds => self.largest(OutcomeKey::Odds),
            Strategy::Percentage => self.largest(OutcomeKey::OddsPercentage),
            Strategy::SmartMoney => self.largest(OutcomeKey::TopPoints),
            Strategy::Number1 => number(0),
            Strategy::Number2 => number(1),
            Strategy::Number3 => number(2),
            Strategy::Number4 => number(3),
            Strategy::Number5 => number(4),
            Strategy::Number6 => number(5),
            Strategy::Number7 => number(6),
            Strategy::Number8 => number(7),
            Strategy::Smart => {
                let b = self.outcomes.get(1).map_or(0.0, |o| o.percentage_users);
                let diff = (self.outcomes[0].percentage_users - b).abs();
                if diff < self.settings.percentage_gap {
                    self.largest(OutcomeKey::Odds)
                } else {
                    self.largest(OutcomeKey::TotalUsers)
                }
            }
        };
        let o = &self.outcomes[choice];
        let mut amount = ((balance as f64 * self.settings.percentage / 100.0) as i64)
            .min(self.settings.max_points);
        if self.settings.stealth_mode && amount >= o.top_points {
            // no top bet known yet gives 0: too small, so the bet is skipped
            amount = ((o.top_points as f64 - rand::rng().random_range(1.0..5.0)) as i64).max(0);
        }
        let d = Decision {
            choice,
            amount,
            id: o.id.clone(),
        };
        self.decision = Some(d.clone());
        Some(d)
    }

    /// Returns (skip, compared value) for the configured filter condition.
    pub fn skip(&self) -> (bool, f64) {
        let Some(f) = self.settings.filter_condition else {
            return (false, 0.0);
        };
        let value = match f.by {
            OutcomeKey::TotalUsers | OutcomeKey::TotalPoints => {
                self.outcomes.iter().map(|o| o.get(f.by)).sum()
            }
            _ => {
                let idx = self.decision.as_ref().map_or(0, |d| d.choice);
                self.outcomes.get(idx).map_or(0.0, |o| o.get(f.by))
            }
        };
        let pass = match f.condition {
            Condition::Gt => value > f.value,
            Condition::Lt => value < f.value,
            Condition::Gte => value >= f.value,
            Condition::Lte => value <= f.value,
        };
        (!pass, value)
    }
}

/// Compact number formatting like python `millify(n, precision=2)`: 1234 -> 1.23k.
pub fn millify(n: i64) -> String {
    let units = ["", "k", "M", "B", "T"];
    let mut x = n as f64;
    let mut i = 0;
    while x.abs() >= 1000.0 && i < units.len() - 1 {
        x /= 1000.0;
        i += 1;
    }
    let s = format!("{:.2}", x);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s}{}", units[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DelayMode, FilterCondition};
    use serde_json::json;

    fn settings(strategy: Strategy) -> BetSettings {
        BetSettings {
            strategy,
            percentage: 10.0,
            percentage_gap: 20.0,
            max_points: 50_000,
            minimum_points: 0,
            stealth_mode: false,
            filter_condition: None,
            delay: 6.0,
            delay_mode: DelayMode::FromEnd,
        }
    }

    fn bet(strategy: Strategy) -> Bet {
        let outcomes = json!([
            {"id": "a", "title": "Yes", "color": "BLUE", "total_users": 30, "total_points": 1000, "top_predictors": [{"points": 400}, {"points": 100}]},
            {"id": "b", "title": "No", "color": "PINK", "total_users": 70, "total_points": 3000, "top_predictors": [{"points": 900}]}
        ]);
        let mut b = Bet::new(&outcomes, settings(strategy));
        b.update_outcomes(&outcomes);
        b
    }

    #[test]
    fn odds_and_percentages() {
        let b = bet(Strategy::Smart);
        assert_eq!(b.outcomes[0].percentage_users, 30.0);
        assert_eq!(b.outcomes[0].odds, 4.0);
        assert_eq!(b.outcomes[0].odds_percentage, 25.0);
        assert_eq!(b.outcomes[1].odds, 1.33);
        assert_eq!(b.outcomes[1].top_points, 900);
    }

    #[test]
    fn strategies_pick_expected_outcome() {
        // gap 40 >= 20 so SMART follows the crowd
        assert_eq!(bet(Strategy::Smart).calculate(10_000).unwrap().id, "b");
        assert_eq!(bet(Strategy::HighOdds).calculate(10_000).unwrap().id, "a");
        assert_eq!(bet(Strategy::MostVoted).calculate(10_000).unwrap().id, "b");
        assert_eq!(bet(Strategy::Number2).calculate(10_000).unwrap().id, "b");
        assert_eq!(bet(Strategy::Number8).calculate(10_000).unwrap().id, "a");
        assert_eq!(bet(Strategy::Smart).calculate(10_000).unwrap().amount, 1000);
    }

    #[test]
    fn stealth_and_cap() {
        let mut b = bet(Strategy::HighOdds);
        b.settings.stealth_mode = true;
        let d = b.calculate(100_000).unwrap(); // 10k >= top 400 -> just under 400
        assert!((395..400).contains(&d.amount), "{}", d.amount);
        let mut b = bet(Strategy::HighOdds);
        b.settings.max_points = 50;
        assert_eq!(b.calculate(100_000).unwrap().amount, 50);
    }

    #[test]
    fn filter_condition() {
        let mut b = bet(Strategy::Smart);
        b.settings.filter_condition = Some(FilterCondition {
            by: OutcomeKey::TotalUsers,
            condition: Condition::Lte,
            value: 800.0,
        });
        b.calculate(1000);
        assert_eq!(b.skip(), (false, 100.0));
        b.settings.filter_condition = Some(FilterCondition {
            by: OutcomeKey::Odds,
            condition: Condition::Gt,
            value: 2.0,
        });
        assert_eq!(b.skip(), (true, 1.33));

        // totals cover every outcome, not just the first two
        b.outcomes.push(Outcome {
            total_users: 900,
            ..Default::default()
        });
        b.settings.filter_condition = Some(FilterCondition {
            by: OutcomeKey::TotalUsers,
            condition: Condition::Lte,
            value: 500.0,
        });
        assert_eq!(b.skip(), (true, 1000.0));
    }

    #[test]
    fn millify_matches_python() {
        assert_eq!(millify(999), "999");
        assert_eq!(millify(1234), "1.23k");
        assert_eq!(millify(50_000), "50k");
        assert_eq!(millify(2_500_000), "2.5M");
    }
}
