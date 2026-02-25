use chrono::{DateTime, Duration, Utc};
use claude_split_core::*;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Dashboard,
    History,
    Alerts,
}

impl Screen {
    pub fn title(&self) -> &str {
        match self {
            Screen::Dashboard => "Dashboard",
            Screen::History => "History",
            Screen::Alerts => "Alerts",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Screen::Dashboard => Screen::History,
            Screen::History => Screen::Alerts,
            Screen::Alerts => Screen::Dashboard,
        }
    }

    pub fn prev(&self) -> Self {
        match self {
            Screen::Dashboard => Screen::Alerts,
            Screen::History => Screen::Dashboard,
            Screen::Alerts => Screen::History,
        }
    }
}

pub struct AppState {
    pub screen: Screen,
    pub config: SplitConfig,
    pub split_state: SplitState,
    pub local_user: UserId,
    pub session_window: Option<SessionWindow>,
    pub weekly_window: Option<WeeklyWindow>,
    pub alerts: Vec<UsageAlert>,
    pub should_quit: bool,
    pub last_refresh: DateTime<Utc>,
    pub partner_active: bool,
    pub history_scroll: u16,
    pub selected_alert: usize,
    /// Dynamic session budget estimated via P90 analysis
    pub session_budget_tokens: u64,
    /// Dynamic weekly budget estimated via P90 analysis
    pub weekly_budget_tokens: u64,
}

impl AppState {
    pub fn new(config: SplitConfig, local_user: UserId) -> Self {
        // Default budgets based on plan, will be refined by P90 after first data load
        let default_session = match config.plan_multiplier {
            1 => 19_000,
            5 => 88_000,
            20 => 220_000,
            _ => 88_000,
        };
        Self {
            screen: Screen::Dashboard,
            config,
            local_user,
            split_state: SplitState::default(),
            session_window: None,
            weekly_window: None,
            alerts: Vec::new(),
            should_quit: false,
            last_refresh: Utc::now(),
            partner_active: false,
            history_scroll: 0,
            selected_alert: 0,
            session_budget_tokens: default_session,
            weekly_budget_tokens: default_session * 10,
        }
    }

    /// Get usage fraction for a user in the current session.
    /// Uses P90-estimated session budget (shared between both users).
    pub fn session_usage_fraction(&self, hostname: &str) -> f64 {
        let usage = self.split_state.session_usage.get(hostname);
        match usage {
            Some(u) => u.total_tokens.total() as f64 / self.session_budget_tokens.max(1) as f64,
            None => 0.0,
        }
    }

    /// Get usage fraction for a user in the current week.
    /// Uses P90-estimated weekly budget (shared between both users).
    pub fn weekly_usage_fraction(&self, hostname: &str) -> f64 {
        let usage = self.split_state.weekly_usage.get(hostname);
        match usage {
            Some(u) => u.total_tokens.total() as f64 / self.weekly_budget_tokens.max(1) as f64,
            None => 0.0,
        }
    }

    /// Get total combined usage fraction for the session.
    pub fn total_session_fraction(&self) -> f64 {
        self.split_state
            .session_usage
            .keys()
            .map(|k| self.session_usage_fraction(k))
            .sum()
    }

    /// Get total combined usage fraction for the week.
    pub fn total_weekly_fraction(&self) -> f64 {
        self.split_state
            .weekly_usage
            .keys()
            .map(|k| self.weekly_usage_fraction(k))
            .sum()
    }

    /// Get per-user estimated cost this week.
    pub fn user_weekly_cost(&self, hostname: &str) -> f64 {
        self.split_state
            .weekly_usage
            .get(hostname)
            .map(|u| u.estimated_cost_usd)
            .unwrap_or(0.0)
    }

    /// Calculate who owes whom and how much.
    /// Positive means the user owes the other, negative means they're owed.
    pub fn settlement_balance(&self, hostname: &str) -> f64 {
        let fair_share = self.config.per_user_monthly_cost();
        let total_cost: f64 = self
            .split_state
            .weekly_usage
            .values()
            .map(|u| u.estimated_cost_usd)
            .sum();
        let user_cost = self.user_weekly_cost(hostname);
        let user_proportion = if total_cost > 0.0 {
            user_cost / total_cost
        } else {
            0.5
        };
        // If they used more than their share, they owe the difference
        (user_proportion - 0.5) * self.config.monthly_cost_usd
    }

    /// Format remaining time nicely.
    pub fn format_duration(d: Duration) -> String {
        if d <= Duration::zero() {
            return "expired".into();
        }
        let hours = d.num_hours();
        let mins = d.num_minutes() % 60;
        if hours > 24 {
            let days = d.num_days();
            format!("{}d {}h", days, hours % 24)
        } else {
            format!("{}h {:02}m", hours, mins)
        }
    }
}
