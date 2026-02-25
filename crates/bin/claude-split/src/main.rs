use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use clap::{Parser, Subcommand};
use crossterm::{
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::path::PathBuf;
use tracing::info;

use claude_split_core::*;
use claude_split_notify as notifier;
use claude_split_parser as parser;
use claude_split_sync::{ActivityLock, FileSync, UserSnapshot};
use claude_split_tui::{events, ui, AppState};

#[derive(Parser)]
#[command(
    name = "claude-split",
    about = "Track and split Claude usage between two users",
    version
)]
struct Cli {
    /// Path to config file
    #[arg(short, long, default_value = "~/.config/claude-split/config.toml")]
    config: String,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the interactive TUI (default)
    Tui,
    /// Print compact status line (for Claude Code hooks)
    Statusline,
    /// Sync local usage to shared directory
    Sync,
    /// Initialize configuration
    Init {
        /// Your display name
        #[arg(short, long)]
        name: String,
        /// Shared sync directory path
        #[arg(short, long)]
        sync_dir: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Init logging to file (not stdout, that's for TUI)
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("claude_split=debug".parse()?),
        )
        .with_writer(|| {
            let log_dir = dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("claude-split");
            std::fs::create_dir_all(&log_dir).ok();
            let log_path = log_dir.join("claude-split.log");
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)
                .unwrap_or_else(|_| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .write(true)
                        .open("/dev/null")
                        .unwrap()
                })
        })
        .init();

    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Init { name, sync_dir } => cmd_init(&name, &sync_dir),
        Commands::Sync => cmd_sync(&cli.config),
        Commands::Statusline => cmd_statusline(&cli.config),
        Commands::Tui => cmd_tui(&cli.config).await,
    }
}

fn load_config(config_path: &str) -> Result<AppConfig> {
    let expanded = shellexpand::tilde(config_path);
    let path = PathBuf::from(expanded.as_ref());

    if !path.exists() {
        anyhow::bail!(
            "Config not found at {}. Run `claude-split init --name <name> --sync-dir <path>` first.",
            path.display()
        );
    }

    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read config: {}", path.display()))?;
    let config: AppConfig =
        toml::from_str(&content).with_context(|| "Failed to parse config")?;
    Ok(config)
}

#[derive(serde::Deserialize, serde::Serialize)]
struct AppConfig {
    display_name: String,
    sync_dir: String,
    monthly_cost_usd: Option<f64>,
    plan_multiplier: Option<u32>,
    alert_thresholds: Option<Vec<f64>>,
}

fn cmd_init(name: &str, sync_dir: &str) -> Result<()> {
    // Use XDG-style ~/.config/claude-split/ to match the CLI --config default
    let config_dir = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("claude-split");
    std::fs::create_dir_all(&config_dir)?;

    let config = AppConfig {
        display_name: name.into(),
        sync_dir: sync_dir.into(),
        monthly_cost_usd: Some(100.0),
        plan_multiplier: Some(5),
        alert_thresholds: Some(vec![0.5, 0.75, 0.9]),
    };

    let config_path = config_dir.join("config.toml");
    let toml_str = toml::to_string_pretty(&config)?;
    std::fs::write(&config_path, &toml_str)?;

    // Create sync directory
    let expanded_sync = shellexpand::tilde(sync_dir);
    std::fs::create_dir_all(expanded_sync.as_ref())?;

    println!("✓ Config written to {}", config_path.display());
    println!("✓ Sync directory created at {}", sync_dir);
    println!();
    println!("Next steps:");
    println!("  1. Share {} between both machines (Syncthing/NAS)", sync_dir);
    println!("  2. Run `claude-split init` on the other machine too");
    println!("  3. Run `claude-split` to start the TUI");

    Ok(())
}

fn cmd_sync(config_path: &str) -> Result<()> {
    let config = load_config(config_path)?;
    let user = UserId::local(&config.display_name);
    let sync_dir = shellexpand::tilde(&config.sync_dir);
    let sync = FileSync::new(sync_dir.as_ref(), user.clone())?;

    // Parse local usage
    let records = parser::parse_all(&user)?;
    println!("Parsed {} records from local Claude Code data", records.len());

    // Build current period usage
    let now = Utc::now();
    let five_hours_ago = now - Duration::hours(5);
    let seven_days_ago = now - Duration::days(7);

    let session_records = parser::filter_time_range(&records, five_hours_ago, now);
    let weekly_records = parser::filter_time_range(&records, seven_days_ago, now);

    let session_usage = parser::aggregate_period(&session_records);
    let weekly_usage = parser::aggregate_period(&weekly_records);
    let daily_history = parser::aggregate_daily(&records);

    let snapshot = UserSnapshot {
        user: user.clone(),
        updated_at: now,
        session_usage,
        weekly_usage,
        daily_history,
    };

    sync.write_snapshot(&snapshot)?;
    println!("✓ Synced usage to shared directory");

    // Show combined state
    let state = sync.build_split_state()?;
    println!(
        "Found {} users in sync: {:?}",
        state.session_usage.len(),
        state.session_usage.keys().collect::<Vec<_>>()
    );

    Ok(())
}

fn cmd_statusline(config_path: &str) -> Result<()> {
    let config = load_config(config_path)?;
    let user = UserId::local(&config.display_name);
    let sync_dir = shellexpand::tilde(&config.sync_dir);
    let sync = FileSync::new(sync_dir.as_ref(), user.clone())?;

    // Parse fresh local data and update the snapshot
    let records = parser::parse_all(&user)?;
    let now = Utc::now();
    let five_hours_ago = now - Duration::hours(5);
    let seven_days_ago = now - Duration::days(7);

    let session_records = parser::filter_time_range(&records, five_hours_ago, now);
    let weekly_records = parser::filter_time_range(&records, seven_days_ago, now);

    let snapshot = claude_split_sync::UserSnapshot {
        user: user.clone(),
        updated_at: now,
        session_usage: parser::aggregate_period(&session_records),
        weekly_usage: parser::aggregate_period(&weekly_records),
        daily_history: parser::aggregate_daily(&records),
    };
    sync.write_snapshot(&snapshot)?;

    // Read combined state (includes partner's snapshot if present)
    let state = sync.build_split_state()?;
    let snapshots = sync.read_all_snapshots().unwrap_or_default();

    // Use P90 budget estimate based on local history
    let plan_multiplier = config.plan_multiplier.unwrap_or(5);
    let session_budget = parser::estimate_session_budget_p90(&records, plan_multiplier).max(1);

    let mut users: Vec<(String, f64)> = state
        .session_usage
        .iter()
        .map(|(hostname, usage)| {
            // Look up display name from snapshot; fall back to hostname
            let display_name = snapshots
                .iter()
                .find(|s| &s.user.hostname == hostname)
                .map(|s| s.user.display_name.clone())
                .unwrap_or_else(|| hostname.clone());
            let frac = usage.total_tokens.total() as f64 / session_budget as f64;
            (display_name, frac)
        })
        .collect();

    // Show local user first
    users.sort_by_key(|(name, _)| if name == &config.display_name { 0 } else { 1 });

    // Session time remaining from first message in the window
    let session_remaining = session_records.first().map(|r| {
        let expires = r.timestamp + Duration::hours(5);
        let remaining = expires - now;
        if remaining < Duration::zero() { Duration::zero() } else { remaining }
    });

    let line = notifier::statusline(&users, session_remaining, None);
    print!("{}", line);

    Ok(())
}

async fn cmd_tui(config_path: &str) -> Result<()> {
    let config = load_config(config_path)?;
    let user = UserId::local(&config.display_name);
    let sync_dir_expanded = shellexpand::tilde(&config.sync_dir).into_owned();

    let mut split_config = SplitConfig {
        monthly_cost_usd: config.monthly_cost_usd.unwrap_or(100.0),
        plan_multiplier: config.plan_multiplier.unwrap_or(5),
        alert_thresholds: config
            .alert_thresholds
            .unwrap_or_else(|| vec![0.5, 0.75, 0.9]),
        ..Default::default()
    };

    let sync = FileSync::new(&sync_dir_expanded, user.clone())?;
    let activity_lock = ActivityLock::new(
        std::path::Path::new(&sync_dir_expanded),
        &user.hostname,
    );
    activity_lock.acquire()?;

    // Initial data load
    let mut app = AppState::new(split_config.clone(), user.clone());
    refresh_data(&sync, &user, &mut app, &mut split_config)?;

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Watch for sync changes
    let change_rx = sync.watch_changes().ok();

    // Alert tracker
    let mut alert_tracker = notifier::AlertTracker::new();

    // Main loop
    let tick_rate = std::time::Duration::from_millis(250);
    let mut last_refresh = std::time::Instant::now();
    let refresh_interval = std::time::Duration::from_secs(30);

    loop {
        // Render
        terminal.draw(|f| ui::render(f, &app))?;

        // Handle input
        let needs_refresh = events::handle_events(&mut app, tick_rate)?;

        if app.should_quit {
            break;
        }

        // Check for sync file changes
        let sync_changed = change_rx
            .as_ref()
            .map(|rx| rx.try_recv().is_ok())
            .unwrap_or(false);

        // Periodic or triggered refresh
        if needs_refresh || sync_changed || last_refresh.elapsed() >= refresh_interval {
            refresh_data(&sync, &user, &mut app, &mut split_config)?;

            // Check thresholds and fire alerts
            for user_cfg in &split_config.users {
                let session_frac = app.session_usage_fraction(&user_cfg.hostname);
                let alerts = notifier::check_thresholds(
                    user_cfg,
                    session_frac,
                    claude_split_core::AlertPeriod::Session,
                    &split_config,
                    &mut alert_tracker,
                );

                for alert in &alerts {
                    app.alerts.push(alert.clone());
                    // Only desktop-notify for local user
                    if user_cfg.hostname == user.hostname {
                        notifier::send_terminal_bell();
                        let _ = notifier::send_desktop_notification(alert);
                    }
                }
            }

            // Keep activity lock fresh
            activity_lock.acquire()?;
            last_refresh = std::time::Instant::now();
        }

        // Check partner activity
        for u in &split_config.users {
            if u.hostname != user.hostname {
                app.partner_active = ActivityLock::is_active(
                    std::path::Path::new(&sync_dir_expanded),
                    &u.hostname,
                );
            }
        }
    }

    // Cleanup
    drop(activity_lock);
    disable_raw_mode()?;
    execute!(io::stdout(), LeaveAlternateScreen)?;

    Ok(())
}

fn refresh_data(
    sync: &FileSync,
    user: &UserId,
    app: &mut AppState,
    split_config: &mut SplitConfig,
) -> Result<()> {
    let now = Utc::now();
    let five_hours_ago = now - Duration::hours(5);
    let seven_days_ago = now - Duration::days(7);

    // Parse local data
    let records = parser::parse_all(user)?;
    let session_records = parser::filter_time_range(&records, five_hours_ago, now);
    let weekly_records = parser::filter_time_range(&records, seven_days_ago, now);

    // Build and write snapshot
    let snapshot = UserSnapshot {
        user: user.clone(),
        updated_at: now,
        session_usage: parser::aggregate_period(&session_records),
        weekly_usage: parser::aggregate_period(&weekly_records),
        daily_history: parser::aggregate_daily(&records),
    };
    sync.write_snapshot(&snapshot)?;

    // Read combined state
    let state = sync.build_split_state()?;

    // Update config with discovered users
    split_config.users = state
        .session_usage
        .keys()
        .chain(state.weekly_usage.keys())
        .chain(state.daily_history.keys())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .map(|hostname| {
            // Try to find display name from snapshots
            let snapshots = sync.read_all_snapshots().unwrap_or_default();
            snapshots
                .iter()
                .find(|s| &s.user.hostname == hostname)
                .map(|s| s.user.clone())
                .unwrap_or_else(|| UserId {
                    hostname: hostname.clone(),
                    display_name: hostname.clone(),
                })
        })
        .collect();

    // Detect session window from first message in range
    if !session_records.is_empty() {
        let first_msg = session_records.first().unwrap().timestamp;
        app.session_window = Some(SessionWindow::new(first_msg));
    }

    // Detect weekly window
    if !weekly_records.is_empty() {
        let first_msg = weekly_records.first().unwrap().timestamp;
        app.weekly_window = Some(WeeklyWindow::new(first_msg));
    }

    app.split_state = state;
    app.config = split_config.clone();
    app.last_refresh = now;

    // Update budgets via P90 estimation from local user's full history
    app.session_budget_tokens =
        parser::estimate_session_budget_p90(&records, split_config.plan_multiplier);
    app.weekly_budget_tokens =
        parser::estimate_weekly_budget_p90(&records, split_config.plan_multiplier);

    Ok(())
}
