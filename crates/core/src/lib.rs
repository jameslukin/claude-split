use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Identifies a user by their machine hostname.
/// Since both users share one Claude account, the machine they're on
/// is the differentiator.
#[derive(Debug, Clone, Hash, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserId {
    pub hostname: String,
    pub display_name: String,
}

impl UserId {
    pub fn local(display_name: impl Into<String>) -> Self {
        let hostname = hostname::get()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "unknown".into());
        Self {
            hostname,
            display_name: display_name.into(),
        }
    }
}

/// Token counts from a single Claude interaction.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
}

impl TokenUsage {
    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_creation_tokens + self.cache_read_tokens
    }

    /// Estimated cost in USD using approximate API-equivalent rates.
    /// These are rough estimates since Pro/Max is subscription-based,
    /// but useful for proportional fairness calculations.
    pub fn estimated_cost_usd(&self, model: &str) -> f64 {
        let (input_rate, output_rate) = model_rates(model);
        let input_cost =
            (self.input_tokens + self.cache_read_tokens) as f64 * input_rate / 1_000_000.0;
        let output_cost = self.output_tokens as f64 * output_rate / 1_000_000.0;
        let cache_cost = self.cache_creation_tokens as f64 * input_rate * 1.25 / 1_000_000.0;
        input_cost + output_cost + cache_cost
    }

    pub fn accumulate(&mut self, other: &TokenUsage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
    }
}

/// Per-million-token rates (input, output) for cost estimation.
fn model_rates(model: &str) -> (f64, f64) {
    match model {
        m if m.contains("opus") => (15.0, 75.0),
        m if m.contains("sonnet") => (3.0, 15.0),
        m if m.contains("haiku") => (0.25, 1.25),
        _ => (3.0, 15.0), // default to sonnet rates
    }
}

/// A single parsed usage record from a JSONL conversation entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageRecord {
    pub timestamp: DateTime<Utc>,
    pub user: UserId,
    pub model: String,
    pub tokens: TokenUsage,
    pub session_id: String,
    pub project: Option<String>,
    /// Source surface: "claude-code", "claude-web", "claude-desktop"
    pub source: String,
}

/// Aggregated usage for a user within a time period.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserPeriodUsage {
    pub total_tokens: TokenUsage,
    pub estimated_cost_usd: f64,
    pub message_count: u64,
    pub model_breakdown: HashMap<String, TokenUsage>,
    pub sessions: u64,
}

impl UserPeriodUsage {
    pub fn add_record(&mut self, record: &UsageRecord) {
        self.total_tokens.accumulate(&record.tokens);
        self.estimated_cost_usd += record.tokens.estimated_cost_usd(&record.model);
        self.message_count += 1;
        self.model_breakdown
            .entry(record.model.clone())
            .or_default()
            .accumulate(&record.tokens);
    }
}

/// Tracks the 5-hour rolling window that Claude uses for session limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionWindow {
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl SessionWindow {
    pub fn new(started_at: DateTime<Utc>) -> Self {
        Self {
            started_at,
            expires_at: started_at + Duration::hours(5),
        }
    }

    pub fn is_active(&self) -> bool {
        Utc::now() < self.expires_at
    }

    pub fn time_remaining(&self) -> Duration {
        let remaining = self.expires_at - Utc::now();
        if remaining < Duration::zero() {
            Duration::zero()
        } else {
            remaining
        }
    }

    pub fn elapsed_fraction(&self) -> f64 {
        let total = (self.expires_at - self.started_at).num_seconds() as f64;
        let elapsed = (Utc::now() - self.started_at).num_seconds() as f64;
        (elapsed / total).clamp(0.0, 1.0)
    }
}

/// Weekly usage period (resets 7 days after first session message).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeeklyWindow {
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl WeeklyWindow {
    pub fn new(started_at: DateTime<Utc>) -> Self {
        Self {
            started_at,
            expires_at: started_at + Duration::days(7),
        }
    }

    pub fn is_active(&self) -> bool {
        Utc::now() < self.expires_at
    }

    pub fn time_remaining(&self) -> Duration {
        let remaining = self.expires_at - Utc::now();
        if remaining < Duration::zero() {
            Duration::zero()
        } else {
            remaining
        }
    }
}

/// The split configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitConfig {
    /// Users in the split (typically 2).
    pub users: Vec<UserId>,
    /// Each user's share as a fraction (e.g., 0.5 for 50/50).
    pub shares: HashMap<String, f64>,
    /// Monthly subscription cost in USD.
    pub monthly_cost_usd: f64,
    /// Plan multiplier (5 for Max 5x).
    pub plan_multiplier: u32,
    /// Alert thresholds as fractions of fair share (e.g., [0.5, 0.75, 0.9]).
    pub alert_thresholds: Vec<f64>,
}

impl Default for SplitConfig {
    fn default() -> Self {
        Self {
            users: Vec::new(),
            shares: HashMap::new(),
            monthly_cost_usd: 100.0,
            plan_multiplier: 5,
            alert_thresholds: vec![0.5, 0.75, 0.9],
        }
    }
}

impl SplitConfig {
    /// Per-user cost per month assuming equal split.
    pub fn per_user_monthly_cost(&self) -> f64 {
        if self.users.is_empty() {
            return self.monthly_cost_usd;
        }
        self.monthly_cost_usd / self.users.len() as f64
    }

    /// Get the share fraction for a user (defaults to equal).
    pub fn user_share(&self, user: &UserId) -> f64 {
        self.shares
            .get(&user.hostname)
            .copied()
            .unwrap_or(1.0 / self.users.len().max(1) as f64)
    }
}

/// Alert state for a user hitting a threshold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAlert {
    pub user: UserId,
    pub threshold: f64,
    pub current_usage_fraction: f64,
    pub period: AlertPeriod,
    pub triggered_at: DateTime<Utc>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AlertPeriod {
    Session,
    Weekly,
}

impl std::fmt::Display for AlertPeriod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AlertPeriod::Session => write!(f, "5hr session"),
            AlertPeriod::Weekly => write!(f, "weekly"),
        }
    }
}

/// Overall state combining both users' data.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SplitState {
    /// Usage per user for the current session window.
    pub session_usage: HashMap<String, UserPeriodUsage>,
    /// Usage per user for the current weekly period.
    pub weekly_usage: HashMap<String, UserPeriodUsage>,
    /// Historical daily totals per user.
    pub daily_history: HashMap<String, Vec<DailyUsage>>,
    /// Active alerts.
    pub alerts: Vec<UsageAlert>,
    /// Last data sync timestamp.
    pub last_sync: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyUsage {
    pub date: chrono::NaiveDate,
    pub tokens: TokenUsage,
    pub estimated_cost_usd: f64,
    pub message_count: u64,
}
