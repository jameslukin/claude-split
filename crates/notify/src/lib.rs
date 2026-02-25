use anyhow::Result;
use claude_split_core::{AlertPeriod, SplitConfig, UsageAlert, UserId};
use chrono::Utc;
use std::collections::HashSet;
use tracing::{info, warn};

/// Tracks which alerts have already been fired to avoid spamming.
pub struct AlertTracker {
    /// Set of (hostname, threshold, period) tuples that have been fired.
    fired: HashSet<(String, u64, String)>,
}

impl AlertTracker {
    pub fn new() -> Self {
        Self {
            fired: HashSet::new(),
        }
    }

    /// Reset fired alerts (e.g., when a new session/week starts).
    pub fn reset(&mut self) {
        self.fired.clear();
    }

    /// Check if an alert has already been fired.
    fn was_fired(&self, user: &UserId, threshold: f64, period: &AlertPeriod) -> bool {
        let key = (
            user.hostname.clone(),
            (threshold * 1000.0) as u64,
            format!("{}", period),
        );
        self.fired.contains(&key)
    }

    /// Mark an alert as fired.
    fn mark_fired(&mut self, user: &UserId, threshold: f64, period: &AlertPeriod) {
        let key = (
            user.hostname.clone(),
            (threshold * 1000.0) as u64,
            format!("{}", period),
        );
        self.fired.insert(key);
    }
}

/// Check usage against thresholds and generate alerts.
pub fn check_thresholds(
    user: &UserId,
    usage_fraction: f64,
    period: AlertPeriod,
    config: &SplitConfig,
    tracker: &mut AlertTracker,
) -> Vec<UsageAlert> {
    let mut alerts = Vec::new();
    let user_share = config.user_share(user);

    for &threshold in &config.alert_thresholds {
        // Usage fraction relative to this user's fair share
        let relative_usage = usage_fraction / user_share;

        if relative_usage >= threshold && !tracker.was_fired(user, threshold, &period) {
            let pct = (threshold * 100.0) as u32;
            let reset_info = match &period {
                AlertPeriod::Session => "next 5hr reset",
                AlertPeriod::Weekly => "weekly reset",
            };

            let alert = UsageAlert {
                user: user.clone(),
                threshold,
                current_usage_fraction: relative_usage,
                period: period.clone(),
                triggered_at: Utc::now(),
                message: format!(
                    "⚠️  {} has used {}% of their {} share (until {})",
                    user.display_name, pct, period, reset_info
                ),
            };

            tracker.mark_fired(user, threshold, &period);
            alerts.push(alert);
        }
    }

    alerts
}

/// Send a desktop notification.
/// On macOS: uses osascript as fallback if notify-rust fails (common on macOS).
/// On Linux: uses libnotify via notify-rust.
pub fn send_desktop_notification(alert: &UsageAlert) -> Result<()> {
    // Try notify-rust first (works on both platforms with proper setup)
    let result = notify_rust::Notification::new()
        .summary("Claude Split — Usage Alert")
        .body(&alert.message)
        .timeout(notify_rust::Timeout::Milliseconds(8000))
        .show();

    match result {
        Ok(_) => {
            info!("Desktop notification sent: {}", alert.message);
            Ok(())
        }
        Err(e) => {
            // Fallback: use osascript on macOS
            #[cfg(target_os = "macos")]
            {
                let script = format!(
                    r#"display notification "{}" with title "Claude Split" subtitle "Usage Alert""#,
                    alert.message.replace('"', r#"\""#)
                );
                match std::process::Command::new("osascript")
                    .arg("-e")
                    .arg(&script)
                    .output()
                {
                    Ok(_) => {
                        info!("macOS notification sent via osascript: {}", alert.message);
                        return Ok(());
                    }
                    Err(e2) => warn!("osascript fallback also failed: {}", e2),
                }
            }

            warn!("Desktop notification failed: {}", e);
            Err(anyhow::anyhow!("Desktop notification failed: {}", e))
        }
    }
}

/// Send a terminal bell notification (works in any terminal).
pub fn send_terminal_bell() {
    print!("\x07");
}

/// Format an alert for TUI display.
pub fn format_alert_tui(alert: &UsageAlert) -> String {
    let pct = (alert.current_usage_fraction * 100.0) as u32;
    format!(
        "[{}] {} — {}% of {} share used",
        alert.triggered_at.format("%H:%M"),
        alert.user.display_name,
        pct,
        alert.period,
    )
}

/// Compact status line suitable for Claude Code hooks.
/// Format: "J:45% F:32% | 5hr: 2h13m | wk: 4d12h"
pub fn statusline(
    users: &[(String, f64)], // (display_name, usage_fraction)
    session_remaining: Option<chrono::Duration>,
    weekly_remaining: Option<chrono::Duration>,
) -> String {
    let user_parts: Vec<String> = users
        .iter()
        .map(|(name, frac)| {
            let initial = name.chars().next().unwrap_or('?');
            format!("{}:{:.0}%", initial, frac * 100.0)
        })
        .collect();

    let mut parts = vec![user_parts.join(" ")];

    if let Some(remaining) = session_remaining {
        let hours = remaining.num_hours();
        let mins = remaining.num_minutes() % 60;
        parts.push(format!("5hr: {}h{:02}m", hours, mins));
    }

    if let Some(remaining) = weekly_remaining {
        let days = remaining.num_days();
        let hours = remaining.num_hours() % 24;
        parts.push(format!("wk: {}d{}h", days, hours));
    }

    parts.join(" │ ")
}
