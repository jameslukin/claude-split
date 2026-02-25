use crate::state::{AppState, Screen};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    symbols,
    text::{Line, Span},
    widgets::{
        Bar, BarChart, BarGroup, Block, Borders, Gauge, List, ListItem, Padding, Paragraph, Row,
        Scrollbar, ScrollbarOrientation, ScrollbarState, Table, Tabs,
    },
    Frame,
};

const ACCENT: Color = Color::Rgb(190, 140, 255); // Soft purple
const USER_1: Color = Color::Rgb(100, 200, 255); // Cyan-blue
const USER_2: Color = Color::Rgb(255, 180, 100); // Warm orange
const WARN: Color = Color::Rgb(255, 200, 80);
const DANGER: Color = Color::Rgb(255, 100, 100);
const DIM: Color = Color::Rgb(100, 100, 120);
const BG: Color = Color::Rgb(20, 20, 30);

pub fn render(f: &mut Frame, app: &AppState) {
    let size = f.area();

    // Main layout: tabs bar + content + status bar
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Tab bar
            Constraint::Min(10),  // Content
            Constraint::Length(3), // Status bar
        ])
        .split(size);

    render_tabs(f, app, outer[0]);

    match app.screen {
        Screen::Dashboard => render_dashboard(f, app, outer[1]),
        Screen::History => render_history(f, app, outer[1]),
        Screen::Alerts => render_alerts(f, app, outer[1]),
    }

    render_status_bar(f, app, outer[2]);
}

fn render_tabs(f: &mut Frame, app: &AppState, area: Rect) {
    let titles = vec!["[1] Dashboard", "[2] History", "[3] Alerts"];
    let selected = match app.screen {
        Screen::Dashboard => 0,
        Screen::History => 1,
        Screen::Alerts => 2,
    };

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::BOTTOM)
                .title(" claude-split ")
                .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
        )
        .select(selected)
        .style(Style::default().fg(DIM))
        .highlight_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .divider("│");

    f.render_widget(tabs, area);
}

fn render_dashboard(f: &mut Frame, app: &AppState, area: Rect) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),  // Session window info
            Constraint::Length(10), // Usage bars
            Constraint::Min(6),    // Split summary
        ])
        .margin(1)
        .split(area);

    render_session_info(f, app, layout[0]);
    render_usage_bars(f, app, layout[1]);
    render_split_summary(f, app, layout[2]);
}

fn render_session_info(f: &mut Frame, app: &AppState, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    // Session window gauge
    let session_frac = app
        .session_window
        .as_ref()
        .map(|w| w.elapsed_fraction())
        .unwrap_or(0.0);
    let session_remaining = app
        .session_window
        .as_ref()
        .map(|w| AppState::format_duration(w.time_remaining()))
        .unwrap_or_else(|| "no active session".into());

    let session_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" 5hr Session Window ")
                .title_style(Style::default().fg(ACCENT)),
        )
        .gauge_style(
            Style::default().fg(if session_frac > 0.8 {
                DANGER
            } else if session_frac > 0.6 {
                WARN
            } else {
                ACCENT
            }),
        )
        .ratio(session_frac)
        .label(format!("{} remaining", session_remaining));

    f.render_widget(session_gauge, cols[0]);

    // Weekly window gauge
    let weekly_frac = app
        .weekly_window
        .as_ref()
        .map(|w| {
            let total = (w.expires_at - w.started_at).num_seconds() as f64;
            let elapsed = (chrono::Utc::now() - w.started_at).num_seconds() as f64;
            (elapsed / total).clamp(0.0, 1.0)
        })
        .unwrap_or(0.0);
    let weekly_remaining = app
        .weekly_window
        .as_ref()
        .map(|w| AppState::format_duration(w.time_remaining()))
        .unwrap_or_else(|| "no active week".into());

    let weekly_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Weekly Window ")
                .title_style(Style::default().fg(ACCENT)),
        )
        .gauge_style(
            Style::default().fg(if weekly_frac > 0.85 {
                DANGER
            } else if weekly_frac > 0.7 {
                WARN
            } else {
                ACCENT
            }),
        )
        .ratio(weekly_frac)
        .label(format!("{} remaining", weekly_remaining));

    f.render_widget(weekly_gauge, cols[1]);
}

fn render_usage_bars(f: &mut Frame, app: &AppState, area: Rect) {
    let users: Vec<_> = app.config.users.iter().collect();
    if users.len() < 2 {
        let placeholder = Paragraph::new("Waiting for both users to sync...")
            .style(Style::default().fg(DIM))
            .alignment(Alignment::Center)
            .block(Block::default().borders(Borders::ALL).title(" Usage "));
        f.render_widget(placeholder, area);
        return;
    }

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    for (i, user) in users.iter().enumerate() {
        let color = if i == 0 { USER_1 } else { USER_2 };
        let session_frac = app.session_usage_fraction(&user.hostname);
        let weekly_frac = app.weekly_usage_fraction(&user.hostname);
        let fair_share = app.config.user_share(user);

        let session_pct = (session_frac * 100.0).min(100.0);
        let weekly_pct = (weekly_frac * 100.0).min(100.0);
        let share_pct = (fair_share * 100.0) as u16;

        let is_local = user.hostname == app.local_user.hostname;
        let name = if is_local {
            format!("{} (you)", user.display_name)
        } else {
            let active = if app.partner_active { " 🟢" } else { "" };
            format!("{}{}", user.display_name, active)
        };

        let session_bar_color = if session_frac > fair_share * 0.9 {
            DANGER
        } else if session_frac > fair_share * 0.75 {
            WARN
        } else {
            color
        };

        let text = vec![
            Line::from(vec![
                Span::styled("Session: ", Style::default().fg(DIM)),
                Span::styled(
                    format!("{:.1}%", session_pct),
                    Style::default()
                        .fg(session_bar_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" / {}% share", share_pct),
                    Style::default().fg(DIM),
                ),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::styled("Weekly:  ", Style::default().fg(DIM)),
                Span::styled(
                    format!("{:.1}%", weekly_pct),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::styled("Messages: ", Style::default().fg(DIM)),
                Span::styled(
                    format!(
                        "{}",
                        app.split_state
                            .session_usage
                            .get(&user.hostname)
                            .map(|u| u.message_count)
                            .unwrap_or(0)
                    ),
                    Style::default().fg(color),
                ),
            ]),
        ];

        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", name))
            .title_style(Style::default().fg(color).add_modifier(Modifier::BOLD))
            .border_style(Style::default().fg(if is_local { color } else { DIM }));

        let paragraph = Paragraph::new(text).block(block);
        f.render_widget(paragraph, cols[i]);
    }
}

fn render_split_summary(f: &mut Frame, app: &AppState, area: Rect) {
    let users: Vec<_> = app.config.users.iter().collect();
    let per_user_cost = app.config.per_user_monthly_cost();

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Plan: ", Style::default().fg(DIM)),
            Span::styled(
                format!("Max {}x — ${}/mo", app.config.plan_multiplier, app.config.monthly_cost_usd),
                Style::default().fg(ACCENT),
            ),
            Span::styled(
                format!("  (${:.0}/user)", per_user_cost),
                Style::default().fg(DIM),
            ),
        ]),
        Line::from(""),
    ];

    if users.len() >= 2 {
        let cost_0 = app.user_weekly_cost(&users[0].hostname);
        let cost_1 = app.user_weekly_cost(&users[1].hostname);
        let total_cost = cost_0 + cost_1;
        let balance = if total_cost > 0.0 {
            let proportion_0 = cost_0 / total_cost;
            (proportion_0 - 0.5) * app.config.monthly_cost_usd
        } else {
            0.0
        };

        lines.push(Line::from(vec![
            Span::styled(
                format!("{}: ", users[0].display_name),
                Style::default().fg(USER_1),
            ),
            Span::styled(
                format!("~${:.2}", cost_0),
                Style::default().fg(USER_1).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  │  ", Style::default().fg(DIM)),
            Span::styled(
                format!("{}: ", users[1].display_name),
                Style::default().fg(USER_2),
            ),
            Span::styled(
                format!("~${:.2}", cost_1),
                Style::default().fg(USER_2).add_modifier(Modifier::BOLD),
            ),
        ]));

        lines.push(Line::from(""));

        if balance.abs() > 0.01 {
            let (payer, payee, amount) = if balance > 0.0 {
                (&users[0].display_name, &users[1].display_name, balance)
            } else {
                (&users[1].display_name, &users[0].display_name, -balance)
            };
            lines.push(Line::from(vec![
                Span::styled("Settlement: ", Style::default().fg(DIM)),
                Span::styled(
                    format!("{} owes {} ${:.2}", payer, payee, amount),
                    Style::default().fg(WARN).add_modifier(Modifier::BOLD),
                ),
            ]));
        } else {
            lines.push(Line::from(Span::styled(
                "Usage is balanced ✓",
                Style::default().fg(Color::Green),
            )));
        }
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Split Summary ")
        .title_style(Style::default().fg(ACCENT));
    let paragraph = Paragraph::new(lines).block(block);
    f.render_widget(paragraph, area);
}

fn render_history(f: &mut Frame, app: &AppState, area: Rect) {
    let users: Vec<_> = app.config.users.iter().collect();

    let header = Row::new(vec!["Date", "User", "Messages", "Tokens", "Est. Cost"])
        .style(
            Style::default()
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD),
        )
        .bottom_margin(1);

    let mut rows = Vec::new();
    for user in &users {
        let color = if user.hostname == app.local_user.hostname {
            USER_1
        } else {
            USER_2
        };

        if let Some(daily) = app.split_state.daily_history.get(&user.hostname) {
            for day in daily.iter().rev() {
                rows.push(
                    Row::new(vec![
                        day.date.format("%Y-%m-%d").to_string(),
                        user.display_name.clone(),
                        format!("{}", day.message_count),
                        format_tokens(day.tokens.total()),
                        format!("${:.2}", day.estimated_cost_usd),
                    ])
                    .style(Style::default().fg(color)),
                );
            }
        }
    }

    // Sort rows by date (descending) — they're already partially sorted per user
    // For a proper sort we'd need a different data structure, but this works for display

    let table = Table::new(
        rows,
        [
            Constraint::Length(12),
            Constraint::Length(15),
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Length(10),
        ],
    )
    .header(header)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Daily History ")
            .title_style(Style::default().fg(ACCENT))
            .padding(Padding::horizontal(1)),
    )
    .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));

    f.render_widget(table, area);
}

fn render_alerts(f: &mut Frame, app: &AppState, area: Rect) {
    if app.alerts.is_empty() {
        let placeholder = Paragraph::new("No alerts — usage is within fair share limits ✓")
            .style(Style::default().fg(Color::Green))
            .alignment(Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Alerts ")
                    .title_style(Style::default().fg(ACCENT)),
            );
        f.render_widget(placeholder, area);
        return;
    }

    let items: Vec<ListItem> = app
        .alerts
        .iter()
        .rev()
        .map(|alert| {
            let color = if alert.threshold >= 0.9 {
                DANGER
            } else if alert.threshold >= 0.75 {
                WARN
            } else {
                Color::Yellow
            };

            let content = Line::from(vec![
                Span::styled(
                    format!("[{}] ", alert.triggered_at.format("%H:%M")),
                    Style::default().fg(DIM),
                ),
                Span::styled(&alert.message, Style::default().fg(color)),
            ]);

            ListItem::new(content)
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Alerts ({}) ", app.alerts.len()))
            .title_style(Style::default().fg(ACCENT)),
    );

    f.render_widget(list, area);
}

fn render_status_bar(f: &mut Frame, app: &AppState, area: Rect) {
    let sync_status = match app.split_state.last_sync {
        Some(t) => {
            let ago = chrono::Utc::now() - t;
            if ago.num_seconds() < 60 {
                "synced just now".into()
            } else {
                format!("synced {}m ago", ago.num_minutes())
            }
        }
        None => "not synced".into(),
    };

    let help = "Tab/1-3: switch │ r: refresh │ q: quit";

    let line = Line::from(vec![
        Span::styled(
            format!(" {} ", sync_status),
            Style::default().fg(DIM),
        ),
        Span::styled("│ ", Style::default().fg(DIM)),
        Span::styled(help, Style::default().fg(DIM)),
    ]);

    let bar = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(DIM)),
    );
    f.render_widget(bar, area);
}

fn format_tokens(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        format!("{}", count)
    }
}
