# RavenTrace Collector

A local, one-shot Rust CLI for Codex usage on macOS. It imports active and archived rollouts into SQLite and runs offline. Remote sync defaults to off. This repository contains the collector only.

## Build and install

Use a current stable Rust toolchain (edition 2024, Rust 1.89 or later) and Xcode Command Line Tools on macOS. SQLite is bundled. No Rust runtime or administrator privileges are required after compilation.

```sh
cargo build --release --locked
bin=./target/release/raventrace-collector
"$bin" init
"$bin" collect
"$bin" status
"$bin" install --interval 300
export PATH="$HOME/Library/Application Support/RavenTrace/bin:$PATH"
```

The first collection reads the entire configured history. You can also install directly and let the first scheduled run do this. The installer copies the executable to `~/Library/Application Support/RavenTrace/bin/raventrace-collector`. The PATH change above lasts for the shell session. Use the full path or add the export to your shell profile for other sessions.

The user LaunchAgent at `~/Library/LaunchAgents/dev.raventrace.collector.plist` uses absolute arguments, RunAtLoad and StartInterval. It runs once at login and approximately every five minutes. Each run processes pending bytes, attempts enabled sync and exits. Missed intervals need no special replay. Reinstall after an upgrade or to change the interval. An explicit interval updates the TOML file and can remove comments. Check `launchctl print gui/$(id -u)/dev.raventrace.collector` and `~/Library/Logs/RavenTrace/collector.log`. Use a GUI login session with read access to the configured homes. No daemon runs between invocations.

```sh
raventrace-collector uninstall
# Alternatively, also remove the default RavenTrace database, config, catalog and log
raventrace-collector uninstall --purge
```

The normal uninstall retains local history and device identity. Purge accepts only the default config location. It leaves empty directories, any manually provisioned Keychain entry and custom data directories alone. It never removes provider storage. After uninstall use the build artifact if you need to run another command.

## Configuration

The default data directory is `~/Library/Application Support/RavenTrace`. It holds `collector.sqlite`, a lock, [config.toml](config.toml) and [pricing.toml](pricing.toml). The first invocation creates missing files. Each custom `--config /absolute/path/config.toml` uses its parent as a separate data directory. Use a dedicated directory. There is one installed launchd job per user. Set absolute or home-relative provider paths so scheduled runs see the same inputs.

Start with the included config. Standard discovery uses only `~/.codex/{sessions,archived_sessions}`. Add homes to `providers.codex.additional_homes` for repeated discovery. Disable `integrations.kraiven.enabled` to skip its workspace and profile turn lists. Set `device.name` to distinguish computers. Hostname collection is opt-in. The device UUID lives in the database. Start with a new database on each computer.

Edit the existing tables for local mappings. For example, these plan labels only make sense if you have verified them for your own accounts.

```toml
[attribution.plan_aliases]
team = "Work"
plus = "Personal"
prolite = "Personal"

[attribution.account_aliases]
"provider-account-id" = "Personal"

[attribution.projects]
"github.com/org/frontend" = "Product"
"github.com/org/backend" = "Product"
"~/Dev/monorepo/tools" = "Tools"
"thread-id" = "Experiment"
```

Account aliases accept account, profile or user IDs, in that order. Run `reattribute` after changing aliases or correcting external metadata. Run `recalculate-costs` after editing prices. Both refresh derived metadata and prices without opening rollouts.

## Command guide

All examples below follow `raventrace-collector`. Global flags include `--config`, `--verbose`, `--quiet`, `--json`, `--help` and `--version`. Data goes to stdout and logs to stderr. Exit code 0 indicates success, 1 an operational failure and 2 invalid CLI input or a collection with rejected lines or inaccessible files.

| Command | Purpose |
| --- | --- |
| `init`, `sources`, `doctor` | Initialize and inspect discovery, integrations, launchd and SQLite quick check |
| `install [--interval 300]`, `uninstall [--purge]` | Manage the user job and stable binary |
| `collect [--dry-run]` | Local import. Dry run rolls back usage, checkpoints and run history. Initialization and device metadata can still be written |
| `run` | Collect, commit, then send if enabled |
| `backfill [--from 2026-01-01] [--source ~/.codex-next --source ~/.codex-bak]` | Import configured or specified homes once. The date is inclusive UTC. Earlier records still supply counter context. A later unfiltered run can add earlier events |
| `status [--json]`, `accounts`, `projects` | Inspect coverage, queue and grouped totals |
| `stats [--today \| --days 7 \| --all-time]` | Local calendar days including today. Default is all history |
| `stats --group-by app,model --account Work --app kraiven --json` | Combine case-insensitive filters with one or more dimensions |
| `export --format json`, `jsonl`, `csv` | Stream effective events in an explicit field projection |
| `sync [--status \| --retry]` | Show status or drain due events. Retry overrides the wait |
| `reattribute`, `recalculate-costs`, `rebuild` | Refresh derived data or also reread all configured sources. Historical observations remain available even after a rewind |

Grouping dimensions are `app`, `account`, `project`, `repository`, `model`, `device`, `day`, `agent`, `role`, `session`, `depth` and `subagent`. For example, group by `session,subagent` for exclusive primary and child totals and by `session` for the combined total. The agent count covers threads with usage.

## Privacy and operational scope

Only use trusted local provider directories. The parser reads lines and discards content outside the metadata allowlist. It does not open auth.json. Local paths, branch, commit and account evidence stay in the local database. No option enables prompt capture. Export and sync include names, account labels (possibly provider IDs when no alias exists), normalized repository identifiers and session identifiers. Inspect an export and configure safe aliases before enabling sync. The local database is permission-restricted and unencrypted. Protect backups accordingly.

See [implementation and sync protocol](DESIGN.md) and [local validation](VALIDATION.md). To verify a checkout run `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --workspace` and `cargo build --release`. Tests use synthetic events in temporary directories and a loopback HTTP listener.
