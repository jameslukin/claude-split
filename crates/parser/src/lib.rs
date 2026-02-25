use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use claude_split_core::{DailyUsage, TokenUsage, UsageRecord, UserId, UserPeriodUsage};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tracing::{debug, trace, warn};

/// Raw JSONL entry as stored by Claude Code.
/// The actual format has many fields; we extract what we need.
/// Based on analysis of how ccusage and claude-monitor parse these files.
#[derive(Debug, Deserialize)]
struct RawJsonlEntry {
    #[serde(rename = "type")]
    entry_type: Option<String>,
    /// Pre-calculated cost in USD (added by Claude Code in newer versions)
    #[serde(rename = "costUSD")]
    cost_usd: Option<f64>,
    message: Option<RawMessage>,
    timestamp: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    /// Number of messages in this conversation turn
    #[serde(rename = "numMessages")]
    num_messages: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawMessage {
    role: Option<String>,
    model: Option<String>,
    usage: Option<RawUsage>,
    /// Some entries store cost at the message level
    #[serde(rename = "costUSD")]
    cost_usd: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

/// Discovers Claude Code data directories.
/// On macOS: ~/Library/Application Support/claude/projects/ (primary)
///           ~/.config/claude/projects/ (also checked)
///           ~/.claude/projects/ (legacy)
/// On Linux: ~/.config/claude/projects/ (primary)
///           ~/.claude/projects/ (legacy)
pub fn discover_data_dirs() -> Vec<PathBuf> {
    let mut dirs_found = Vec::new();

    // CLAUDE_CONFIG_DIR env override takes priority
    if let Ok(custom) = std::env::var("CLAUDE_CONFIG_DIR") {
        for dir in custom.split(':') {
            let path = PathBuf::from(dir).join("projects");
            if path.exists() && !dirs_found.contains(&path) {
                dirs_found.push(path);
            }
        }
    }

    // macOS: ~/Library/Application Support/claude/projects/
    // dirs::config_dir() returns this on macOS, ~/.config on Linux
    if let Some(config_dir) = dirs::config_dir() {
        let new_path = config_dir.join("claude").join("projects");
        if new_path.exists() && !dirs_found.contains(&new_path) {
            dirs_found.push(new_path);
        }
    }

    // Also check ~/.config/claude/projects/ explicitly (works on both platforms)
    if let Some(home) = dirs::home_dir() {
        let xdg_path = home.join(".config").join("claude").join("projects");
        if xdg_path.exists() && !dirs_found.contains(&xdg_path) {
            dirs_found.push(xdg_path);
        }
    }

    // Legacy: ~/.claude/projects/
    if let Some(home) = dirs::home_dir() {
        let old_path = home.join(".claude").join("projects");
        if old_path.exists() && !dirs_found.contains(&old_path) {
            dirs_found.push(old_path);
        }
    }

    dirs_found
}

/// Finds all JSONL files in the Claude Code data directories.
pub fn find_jsonl_files(data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();

    for dir in data_dirs {
        let pattern = format!("{}/**/*.jsonl", dir.display());
        match glob::glob(&pattern) {
            Ok(paths) => {
                for entry in paths.flatten() {
                    files.push(entry);
                }
            }
            Err(e) => warn!("Failed to glob {}: {}", pattern, e),
        }
    }

    files.sort();
    files.dedup();
    files
}

/// Extracts the project name from a JSONL file path.
/// Paths look like: ~/.config/claude/projects/<project-hash>/<session>.jsonl
fn extract_project(path: &Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
}

/// Parse a single JSONL file into UsageRecords.
pub fn parse_jsonl_file(path: &Path, user: &UserId) -> Result<Vec<UsageRecord>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read {}", path.display()))?;

    let project = extract_project(path);
    let session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut records = Vec::new();

    for (line_num, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        match serde_json::from_str::<RawJsonlEntry>(line) {
            Ok(entry) => {
                if let Some(record) = convert_entry(entry, user, &session_id, &project) {
                    records.push(record);
                }
            }
            Err(e) => {
                trace!("Skipping line {} in {}: {}", line_num + 1, path.display(), e);
            }
        }
    }

    debug!(
        "Parsed {} records from {}",
        records.len(),
        path.display()
    );
    Ok(records)
}

/// Convert a raw JSONL entry to a UsageRecord if it contains usage data.
fn convert_entry(
    entry: RawJsonlEntry,
    user: &UserId,
    session_id: &str,
    project: &Option<String>,
) -> Option<UsageRecord> {
    let message = entry.message?;

    // We only care about assistant messages with usage data
    if message.role.as_deref() != Some("assistant") {
        return None;
    }

    let usage = message.usage?;
    let tokens = TokenUsage {
        input_tokens: usage.input_tokens.unwrap_or(0),
        output_tokens: usage.output_tokens.unwrap_or(0),
        cache_creation_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
        cache_read_tokens: usage.cache_read_input_tokens.unwrap_or(0),
    };

    // Skip empty usage entries
    if tokens.total() == 0 {
        return None;
    }

    let timestamp = entry
        .timestamp
        .as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);

    let model = message.model.unwrap_or_else(|| "unknown".into());

    Some(UsageRecord {
        timestamp,
        user: user.clone(),
        model,
        tokens,
        session_id: entry
            .session_id
            .unwrap_or_else(|| session_id.to_string()),
        project: project.clone(),
        source: "claude-code".into(),
    })
}

/// Parse all JSONL files and return sorted records.
pub fn parse_all(user: &UserId) -> Result<Vec<UsageRecord>> {
    let data_dirs = discover_data_dirs();
    if data_dirs.is_empty() {
        warn!("No Claude Code data directories found");
        return Ok(Vec::new());
    }

    debug!("Scanning data dirs: {:?}", data_dirs);
    let files = find_jsonl_files(&data_dirs);
    debug!("Found {} JSONL files", files.len());

    let mut all_records = Vec::new();
    for file in &files {
        match parse_jsonl_file(file, user) {
            Ok(records) => all_records.extend(records),
            Err(e) => warn!("Error parsing {}: {}", file.display(), e),
        }
    }

    // Sort chronologically
    all_records.sort_by_key(|r| r.timestamp);
    Ok(all_records)
}

/// Aggregate records into period usage.
pub fn aggregate_period(records: &[UsageRecord]) -> UserPeriodUsage {
    let mut usage = UserPeriodUsage::default();
    let mut session_ids = std::collections::HashSet::new();

    for record in records {
        usage.add_record(record);
        session_ids.insert(record.session_id.clone());
    }
    usage.sessions = session_ids.len() as u64;
    usage
}

/// Aggregate records into daily buckets.
pub fn aggregate_daily(records: &[UsageRecord]) -> Vec<DailyUsage> {
    let mut daily: HashMap<NaiveDate, (TokenUsage, f64, u64)> = HashMap::new();

    for record in records {
        let date = record.timestamp.date_naive();
        let entry = daily.entry(date).or_default();
        entry.0.accumulate(&record.tokens);
        entry.1 += record.tokens.estimated_cost_usd(&record.model);
        entry.2 += 1;
    }

    let mut result: Vec<DailyUsage> = daily
        .into_iter()
        .map(|(date, (tokens, cost, count))| DailyUsage {
            date,
            tokens,
            estimated_cost_usd: cost,
            message_count: count,
        })
        .collect();

    result.sort_by_key(|d| d.date);
    result
}

/// Filter records to a time range.
pub fn filter_time_range(
    records: &[UsageRecord],
    after: DateTime<Utc>,
    before: DateTime<Utc>,
) -> Vec<UsageRecord> {
    records
        .iter()
        .filter(|r| r.timestamp >= after && r.timestamp < before)
        .cloned()
        .collect()
}

/// Estimate the session budget using P90 analysis, inspired by claude-monitor's approach.
/// Scans all sessions from the last 192 hours (8 days) and returns the 90th percentile
/// of per-session token totals as an estimate of the session limit.
/// Falls back to plan-based defaults if insufficient data.
pub fn estimate_session_budget_p90(records: &[UsageRecord], plan_multiplier: u32) -> u64 {
    let cutoff = Utc::now() - chrono::Duration::hours(192);
    let recent: Vec<_> = records.iter().filter(|r| r.timestamp >= cutoff).collect();

    if recent.is_empty() {
        // Fallback defaults based on plan (from claude-monitor's plan limits)
        return match plan_multiplier {
            1 => 19_000,   // Pro
            5 => 88_000,   // Max 5x
            20 => 220_000, // Max 20x
            _ => 88_000,
        };
    }

    // Group by 5-hour windows and sum tokens per window
    let mut window_totals: Vec<u64> = Vec::new();
    let mut current_window_start = recent[0].timestamp;
    let mut current_total: u64 = 0;

    for record in &recent {
        if record.timestamp - current_window_start > chrono::Duration::hours(5) {
            if current_total > 0 {
                window_totals.push(current_total);
            }
            current_window_start = record.timestamp;
            current_total = 0;
        }
        current_total += record.tokens.total();
    }
    if current_total > 0 {
        window_totals.push(current_total);
    }

    if window_totals.len() < 3 {
        // Not enough sessions for P90, use plan default
        return match plan_multiplier {
            1 => 19_000,
            5 => 88_000,
            20 => 220_000,
            _ => 88_000,
        };
    }

    window_totals.sort();
    let p90_idx = ((window_totals.len() as f64) * 0.9).ceil() as usize - 1;
    let p90_idx = p90_idx.min(window_totals.len() - 1);
    window_totals[p90_idx]
}

/// Estimate the weekly budget using P90 of 7-day rolling windows.
pub fn estimate_weekly_budget_p90(records: &[UsageRecord], plan_multiplier: u32) -> u64 {
    // Simpler: multiply session budget by expected sessions per week
    // A week has ~33 possible 5-hour windows, but users typically use 5-15
    let session_budget = estimate_session_budget_p90(records, plan_multiplier);
    // Conservative estimate: ~10 active sessions per week
    session_budget * 10
}
