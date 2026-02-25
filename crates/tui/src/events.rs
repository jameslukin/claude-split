use crate::state::{AppState, Screen};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use std::time::Duration;

pub fn handle_events(app: &mut AppState, timeout: Duration) -> Result<bool> {
    if event::poll(timeout)? {
        if let Event::Key(key) = event::read()? {
            match key.code {
                // Quit
                KeyCode::Char('q') | KeyCode::Esc => {
                    app.should_quit = true;
                }
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    app.should_quit = true;
                }

                // Tab navigation
                KeyCode::Tab => {
                    app.screen = app.screen.next();
                }
                KeyCode::BackTab => {
                    app.screen = app.screen.prev();
                }

                // Number keys for direct screen access
                KeyCode::Char('1') => app.screen = Screen::Dashboard,
                KeyCode::Char('2') => app.screen = Screen::History,
                KeyCode::Char('3') => app.screen = Screen::Alerts,

                // Refresh
                KeyCode::Char('r') => {
                    return Ok(true); // Signal refresh needed
                }

                // History scroll
                KeyCode::Up | KeyCode::Char('k') => {
                    app.history_scroll = app.history_scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    app.history_scroll = app.history_scroll.saturating_add(1);
                }

                _ => {}
            }
        }
    }
    Ok(false)
}
