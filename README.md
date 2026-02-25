# claude-split

A terminal UI for tracking and splitting Claude Max subscription usage between two users.

Built with Rust + [ratatui](https://ratatui.rs). Reads Claude Code's local JSONL session files, syncs usage between machines via a shared filesystem (Syncthing/NAS), and sends alerts when you're approaching your fair share of the budget.

## Why

Claude's Pro/Max plans have no built-in multi-user usage tracking. If you split a Max 5x ($100/mo) subscription with someone, there's no way to see who's using what. This tool solves that by parsing the local JSONL files that Claude Code writes, syncing usage between machines, and showing a real-time dashboard with fair-split tracking.

## Features

- **Real-time dashboard** — see both users' token usage, message counts, and estimated costs
- **Session & weekly tracking** — mirrors Claude's 5hr rolling window and 7-day weekly cap
- **Fair split calculations** — shows who owes whom based on proportional usage
- **Configurable alerts** — desktop + terminal notifications at 50%, 75%, 90% of your share
- **Partner activity indicator** — see if your co-user is currently active
- **Claude Code status bar** — always-visible compact usage line via `statusLine` integration
- **Shared file sync** — no server needed, just a synced directory

## Quick Start

### 1. Install

```bash
cargo install --path crates/bin/claude-split
```

### 2. Initialize on both machines

On machine 1 (James):
```bash
claude-split init --name "James" --sync-dir "~/Sync/claude-split"
```

On machine 2 (Friend):
```bash
claude-split init --name "Alex" --sync-dir "~/Sync/claude-split"
```

Make sure `~/Sync/claude-split` is the same directory on both machines (set up Syncthing, mount a NAS share, etc.).

### 3. Run

```bash
claude-split
```

## Architecture

```
claude-split/
├── crates/
│   ├── core/               # Domain types: UserId, TokenUsage, SplitConfig, alerts
│   ├── parser/             # Reads ~/.claude/projects/**/*.jsonl (and other paths)
│   ├── sync/               # Shared file read/write + filesystem watcher
│   ├── notify/             # Alert threshold checks + desktop notifications
│   ├── tui/                # ratatui screens: Dashboard, History, Alerts
│   └── bin/claude-split/   # CLI entry point with subcommands
└── configs/
    └── example-config.toml
```

### Data Flow

```
┌──────────────────────┐     ┌──────────────────────┐
│  Machine 1 (James)   │     │  Machine 2 (Alex)    │
│                      │     │                      │
│  Claude Code writes  │     │  Claude Code writes  │
│  ~/.config/claude/   │     │  ~/.config/claude/   │
│  projects/**/*.jsonl │     │  projects/**/*.jsonl │
│         │            │     │         │            │
│    parser crate      │     │    parser crate      │
│         │            │     │         │            │
│    james.json ──────►├─────┤◄────── alex.json     │
│                      │     │                      │
│  ~/Sync/claude-split │◄───►│  ~/Sync/claude-split │
│  (synced via         │     │  (synced via         │
│   Syncthing/NAS)     │     │   Syncthing/NAS)     │
└──────────────────────┘     └──────────────────────┘
```

Each machine:
1. Parses its own Claude Code JSONL files
2. Writes a `{hostname}.json` snapshot to the shared sync directory
3. Reads all snapshots to build the combined split state
4. The filesystem watcher detects when the other user's snapshot updates

## Claude Code Integration

### Status Bar (always visible)

Add to `~/.claude/settings.json` to show usage persistently in Claude Code's status bar:

```json
{
  "statusLine": {
    "type": "command",
    "command": "claude-split statusline"
  }
}
```

This shows a compact usage line like `J:12% A:8% │ 5hr: 3h42m` that updates continuously while Claude Code is running. The percentage is relative to the P90-estimated session budget for your plan.

### Manual Check

```bash
# One-shot sync and status
claude-split sync

# Compact statusline (for scripts/hooks)
claude-split statusline
```

## TUI Keybindings

| Key | Action |
|-----|--------|
| `1` / `2` / `3` | Switch to Dashboard / History / Alerts |
| `Tab` / `Shift+Tab` | Cycle screens |
| `r` | Force refresh |
| `j` / `k` | Scroll (History screen) |
| `q` / `Esc` | Quit |

## How Usage Tracking Works

Claude doesn't expose subscription usage via API. Instead, this tool reads Claude Code's local JSONL files which contain per-message token counts. The key insight from [ccusage](https://github.com/ryoppippi/ccusage) is that these files at `~/.claude/projects/` contain complete interaction logs with token breakdowns.

**Limitations:**
- Only tracks Claude Code usage (not claude.ai web/mobile chat — those don't write local files)
- Token budget estimates are approximate since Anthropic doesn't publish exact per-session limits
- The 5hr window detection is heuristic-based (first message timestamp)

**What IS tracked:**
- Input/output tokens per message
- Cache creation and cache read tokens
- Model used (Opus/Sonnet/Haiku)
- Estimated API-equivalent cost (for proportional fairness, not actual billing)

## Configuration

```toml
# ~/.config/claude-split/config.toml

display_name = "James"
sync_dir = "~/Sync/claude-split"
monthly_cost_usd = 100.0    # Max 5x plan
plan_multiplier = 5          # 5 for Max 5x, 20 for Max 20x
alert_thresholds = [0.5, 0.75, 0.9]
```

## Requirements

- Rust 1.85+ (edition 2024)
- Claude Code installed (for JSONL data files)
- A shared filesystem between both machines (Syncthing recommended)
- macOS 13+ or Linux (both fully supported)

## macOS Notes

Both machines being macOS simplifies things:

**Data paths**: Claude Code on macOS stores JSONL files at `~/Library/Application Support/claude/projects/`. The parser auto-discovers this path (and also checks `~/.config/claude/projects/` and `~/.claude/projects/` as fallbacks). You can override with `CLAUDE_CONFIG_DIR`.

**Notifications**: Uses macOS native notifications via `osascript` as a fallback if `notify-rust` has issues. Works with Do Not Disturb, shows in Notification Center.

**Syncthing on macOS**: Install via `brew install syncthing`, then add `~/Sync/claude-split` as a shared folder on both machines. Syncthing handles conflict resolution automatically.

**Menu bar integration**: For an always-visible usage indicator, consider also running [claude-code-usage-monitor-macos](https://github.com/Sapeet/claude-code-usage-monitor-macos) — a Swift menu bar app that reads the same JSONL files. Our TUI complements it with the split-tracking and settlement features.

## Design Decisions (inspired by claude-monitor)

Several ideas were borrowed from [Claude-Code-Usage-Monitor](https://github.com/Maciek-roboblog/Claude-Code-Usage-Monitor):

- **P90 budget estimation**: Instead of hardcoding token limits (which Anthropic doesn't publish precisely), we analyze the last 8 days of sessions and use the 90th percentile of per-session token usage as the estimated session budget. This adapts to your actual plan limits dynamically.
- **5-hour window detection**: Session windows are detected from the first message timestamp, matching Claude's rolling window model.
- **Plan-aware defaults**: Fallback token limits (Pro: 19K, Max5: 88K, Max20: 220K) come from claude-monitor's calibrated values.
- **`costUSD` field**: Newer Claude Code versions include pre-calculated cost in the JSONL entries — we prefer this over manual rate calculation when available.

## License

MIT
