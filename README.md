# TokenCat

<img src="https://img.xiaoran007.cc/20c43892-ca51-43b2-b741-017e296b3794.png" width="96" height="96" alt="TokenCat cat icon">

[![PyPI](https://img.shields.io/pypi/v/tokencat?style=flat-square)](https://pypi.org/project/tokencat/)
[![License](https://img.shields.io/badge/license-GPLv3-blue?style=flat-square)](LICENSE)

**See token usage and estimated costs across your coding agents and subagents.** TokenCat reads local usage records from **Codex, Claude Code, OpenCode, Antigravity, and Hermes**. Use the macOS app to follow usage as records arrive and explore task families, or the CLI to review a period and export JSON.

- **Follow a task and its subagents.** In the app, expand recorded parent-child relationships and distinguish a task's own estimated cost from the cost of its whole family.
- **Understand the numbers.** Explore usage by tool, model, project, and task; inspect cache usage, pricing coverage, unknown prices, and uncertain estimates.
- **Keep collection local and read-only.** No provider credentials are needed for reporting. Session IDs are anonymized and project paths stay hidden by default.

Costs are **API-equivalent estimates, not your bill or remaining subscription quota**. App updates follow locally recorded usage; data can appear only after your coding tool writes it.

[macOS app](#macos-app) · [Terminal CLI](#terminal-cli) · [Prices and privacy](#prices-and-privacy) · [Feedback and contributing](#feedback-and-contributing)

![TokenCat macOS dashboard](https://img.xiaoran007.cc/208f4cb1-9059-4c04-b64c-618e23d9861d.png)

## Choose an interface

Both interfaces support **Codex, Claude Code, OpenCode, Antigravity, and Hermes**. The app requires macOS 14 or newer. The CLI supports macOS and Linux with Python 3.9 or newer; Windows is not supported.

| Interface | Use it for | Availability |
| --- | --- | --- |
| macOS app | Background monitoring, task trees, and interactive breakdowns | Build from source |
| Terminal CLI | Period reviews, provider filters, calendar grouping, and JSON exports | PyPI release or source checkout |

Starting with 0.9.0, the CLI provides local dashboards and JSON export. The older LAN aggregation and report/server commands, Gemini CLI, and GitHub Copilot are unavailable in these versions.

The app and CLI keep separate settings and usage histories; they do not automatically synchronize. To compare results, use the same source roots, time window, time zone, and pricing catalog. Previously collected history can still differ.

## macOS app

### Install from source

You need Rust and Xcode's Swift toolchain with the macOS 26 SDK or newer. The app runs independently of Python and pipx.

Clone this repository, then build and launch:

```bash
git clone https://github.com/xiaoran007/TokenCat.git
cd TokenCat
bash macos/scripts/build-app.sh
open build/TokenCat.app
```

The app is created at `build/TokenCat.app`. Move it to `/Applications` before enabling **Launch at Login** in Settings. To update, rebuild, quit the running copy, and open the new app.

### Use the app

Click the cat in the menu bar to open the usage panel. Choose **Today**, **7 days**, or **30 days**, then open the dashboard for more detail.

In the dashboard you can:

- Search models, projects, and tasks; sort by cost, tokens, or recent activity.
- Switch the activity chart between recorded tokens and known API cost.
- Open a task to inspect its own usage and related subagents.

For a task with recorded subagents, expand its row in **Tasks** and open the parent. **Direct task cost** shows that task's own usage; **Task and subagents** includes its descendants. Open a child to inspect its contribution. Relationships and usage depend on what the source records expose.

Open Settings with the settings button or **Command–comma**. Choose language, appearance, time zone, refresh interval, and source folders. English and Simplified Chinese are included. By default, the app waits two seconds after each refresh before scanning again and refreshes when the Mac wakes. This is near-real-time monitoring of local records, not token-by-token streaming from the provider.

**Settings → General → Show today’s usage in menu bar** optionally adds today’s cost or token count next to the cat icon. It is off by default. Enable it and choose **Menu bar content → Cost** or **Tokens**; both the switch and selection are saved.

In **Settings → General → Menu panel style**, choose **System** for a continuous panel or **Glass cards** for separate usage modules and a grouped action area. The choice is saved and applies immediately to the menu panel. Glass cards use Liquid Glass on macOS 26 or later, standard material on earlier versions, and opaque surfaces when reduced transparency or increased contrast is enabled. Dashboard and Settings keep their existing layouts.

Standard source locations are detected automatically:

| Tool | Default locations |
| --- | --- |
| Codex | `~/.codex/sessions` and `~/.codex/archived_sessions` |
| Claude Code | `~/.claude/projects` and `~/.config/claude/projects` |
| Hermes | `~/.hermes/state.db` and `~/.hermes/profiles/*/state.db`, honoring `HERMES_HOME` |
| OpenCode | `~/.local/share/opencode/opencode.db`, honoring `XDG_DATA_HOME` |
| Antigravity | `conversations` under `~/.gemini/antigravity` and `~/.gemini/antigravity-cli` |

For a remote Hermes instance, use the [CLI over SSH](#hermes-usage-over-ssh). You can change the other tools' source directories in Settings. Project paths stay hidden unless you enable them.

**First run:** use a supported coding tool under the same user account, then choose a TokenCat period containing that activity. You should see recorded tokens for that tool. Missing prices do not mean missing usage; check pricing coverage. If the panel is empty, check source roots in Settings and [troubleshooting](#troubleshooting).

## Terminal CLI

### Install or upgrade

Install or upgrade from PyPI:

```bash
pipx install tokencat
# Update an existing installation:
pipx upgrade tokencat
```

To install from source, you need Python 3.9+, pipx, Rust, and a C compiler:

```bash
git clone https://github.com/xiaoran007/TokenCat.git
cd TokenCat
pipx install .
```

If TokenCat is already installed with pipx, use `pipx install --force .` from this checkout instead.

If you previously installed the candidate alongside TokenCat, remove that extra with `pipx uninject tokencat tokencat-native`. Use `tokencat` for the current CLI. Its first run copies saved candidate usage into the CLI data directory and keeps the original candidate ledger. An existing CLI ledger takes precedence.

### Use the dashboard

After installing, run `tokencat --since 7d`. You should see recorded tokens, model totals, and pricing coverage for supported tools with local activity in that period. No provider login is needed for TokenCat. If the view is empty, check warnings, confirm you used a supported tool under this user account, and try `--since 30d`.

The CLI scans once per dashboard or pricing coverage report. Use the app for automatic background refreshes.

```bash
tokencat                                      # Last seven days
tokencat dashboard                            # Also show recent sessions
tokencat --since 30d --weekly
tokencat --provider claude
tokencat --since 2026-10-01 --until 2026-10-03
tokencat --since 7d --json
TZ=America/New_York tokencat --since 7d
```

Use `--daily`, `--weekly`, or `--monthly` for calendar grouping, and `--theme auto|light|dark` for terminal colors. Repeat `--provider` to select several tools. Time windows use the system time zone; set `TZ` to choose another. `--until` includes the specified end time or the whole day for date-only values.

Standard source locations are detected automatically. Claude honors comma-separated roots in `CLAUDE_CONFIG_DIR` and `XDG_CONFIG_HOME`; OpenCode honors `XDG_DATA_HOME`. Run `tokencat --help` or `tokencat dashboard --help` for all options.

The CLI includes offline prices. Missing prices appear as unknown, and uncertain estimates appear as a range. Use `--no-price` to skip price checks and show usage without cost estimation. JSON exports anonymize session IDs and hide project paths. Diagnostic warnings may include source file paths.

![TokenCat terminal dashboard](https://files.catbox.moe/wo8lwy.png)

### Hermes usage over SSH

If Hermes Desktop connects to an agent running on another machine, usage may be recorded only on that machine. The CLI can read it directly through an existing SSH connection. Replace `my-server` with your SSH host alias.

```bash
tokencat --provider hermes --hermes-ssh my-server --since 7d
tokencat dashboard --hermes-ssh my-server --json
tokencat pricing show --provider hermes --hermes-ssh my-server --since 7d
```

The remote host needs a managed Hermes installation with its Python environment under `~/.hermes/installs/` and per-model usage records. Verify the host key and configure non-interactive SSH access first. TokenCat runs a read-only query on the host. No remote TokenCat installation or background service is required.

Set `TOKENCAT_HERMES_SSH=my-server` in your shell to include the host on future runs. Without an SSH option or environment variable, TokenCat reads local sources and keeps previously collected remote history available offline. Filtering to other tools skips the SSH connection.

**Reading the totals.** Hermes tracks cumulative usage by session, model and task. TokenCat includes auxiliary calls such as background reviews and title generation. If several calls happened between scans, the group appears at its last recorded update. This can shift usage across days, especially on the first scan. Reasoning is included in output once. Models without a known price still contribute to token totals.

### Check and update CLI prices

```bash
tokencat pricing show                           # Active catalog and coverage across local history
tokencat pricing show --provider opencode --since 7d --json
tokencat pricing refresh                        # Download and validate prices immediately
```

The first dashboard or `pricing show` run with pricing enabled checks LiteLLM for current prices. After 24 hours, the next such run checks again. No background process runs between commands. Use `pricing refresh` to download immediately. Both pricing commands accept `--json`.

The CLI saves prices and check times in `~/.tokencat/pricing/litellm.json`. In `pricing show`, **Checked at** shows the last successful check and **Retrieved at** shows when the active prices were downloaded. If prices are unchanged, only the check time advances. Current prices apply to earlier usage too. Updates leave your usage history and the macOS app's catalog unchanged.

If an automatic check fails, the CLI warns you and uses the saved prices or the bundled prices on first use. It waits 10 minutes before trying again on a later run. If the saved file is damaged, run `tokencat pricing refresh` to replace it. You can still check usage with `tokencat --no-price`.

## Prices and privacy

Costs are **API-equivalent estimates, not your bill or subscription balance**. Unknown model prices remain unpriced. Ambiguous recorded usage favors the higher defensible estimate; requests missing from local logs cannot be counted. Usage without a confirmed date may contribute to a window's totals while remaining outside the calendar timeline; warnings explain this difference. Estimates do not include every billing tier, tool fee, or regional adjustment.

Both interfaces include offline prices and show pricing coverage and sources. The app checks for price updates every 24 hours by default; Settings offers manual refresh, other intervals, an off switch, and a custom catalog. Different catalogs, source roots, and independently saved history can produce different totals between interfaces.

Usage collection reads local records by default. When you enable Hermes over SSH, the CLI also retrieves usage counters, model and task labels, timestamps, profile names, and session relationships over that connection. TokenCat does not proxy requests, change provider endpoints, or read OAuth/session credentials for reporting. Reports exclude prompt and response bodies. App and CLI price checks and CLI version checks access the network.

## Troubleshooting

**A tool is missing or shows no usage.** Make sure it has recorded local activity under the same user account. Check source roots in app Settings and warnings in the CLI output. For nonstandard CLI locations, `CLAUDE_CONFIG_DIR` accepts comma-separated Claude roots and `XDG_DATA_HOME` sets the OpenCode data location.

**Costs look different from an invoice.** TokenCat estimates standard API usage, including when a tool is used through a subscription. Check pricing coverage and unknown models before comparing totals. Updating the catalog can change estimates for earlier dates.

**A native extension cannot be loaded.** Reinstall TokenCat using a wheel matching your operating system and architecture. For a source installation, make sure Rust and a C compiler are available, then reinstall. TokenCat requires its native extension to collect usage.

**Where is TokenCat's data stored?** The app keeps usage and downloaded prices in `~/Library/Application Support/TokenCat/`. The CLI keeps usage in `~/.tokencat/usage.sqlite3`. Candidate history remains in `~/.tokencat-candidate/` after migration. Removing source logs does not erase already saved usage.

## Feedback and contributing

- **Missing usage, unexpected totals, or installation trouble?** [Report a bug](https://github.com/xiaoran007/TokenCat/issues/new?template=bug_report.md) with your version, coding tool, time window, and time zone.
- **Did TokenCat help with a real task?** [Share your experience](https://github.com/xiaoran007/TokenCat/issues/new?template=usage_feedback.md), including what was useful and where you got stuck.
- **Have a workflow in mind?** [Suggest an improvement](https://github.com/xiaoran007/TokenCat/issues/new?template=feature_request.md) with a concrete example.
- **Want to contribute?** Start with [the contributor guide](CONTRIBUTING.md) for setup, code locations, and checks. Compatibility fixes, synthetic usage samples, interface improvements, and documentation are welcome.

English and Simplified Chinese are welcome. Review exports and screenshots for private file paths before sharing. Do not attach full logs, databases, credentials, or conversation bodies.

If TokenCat is useful to you, a GitHub star helps others discover it and lets you bookmark the project.
