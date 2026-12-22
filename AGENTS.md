# RavenTrace Collector

This repository builds `raventrace-collector`, a one-shot Rust CLI. On macOS a user LaunchAgent schedules collection. Manual collection works while the job is paused. Keep the collector lightweight, incremental and usable without network access.

Use [README.md](README.md) for user-facing behavior, [DESIGN.md](DESIGN.md) for storage and sync contracts, and [VALIDATION.md](VALIDATION.md) for verification procedures. Keep documentation, CLI help, comments and PRs in English. Respond to the user in Spanish by default.

## Where to make changes

| Area | Entry points |
| --- | --- |
| CLI, configuration and app management | `src/main.rs`, `src/config.rs`, `src/apps/`, `config.toml` |
| Token arithmetic, pricing and normalization | `src/domain.rs`, `pricing.toml` |
| Incremental processing and interfaces | `src/application.rs`, `src/ports.rs` |
| Codex rollouts, Exec streams and AI Factory | `src/adapters/codex.rs`, `exec.rs`, `ai_factory.rs` |
| Attribution, storage and reports | `src/adapters/attribution.rs`, `sqlite.rs`, `report.rs`, `migrations/` |
| Sync, scheduling and shell integration | `src/adapters/http.rs`, `scheduler.rs`, `terminal.rs` |
| macOS installer and disk image | `packaging/macos/`, `scripts/build-dmg.sh` |

Keep domain logic independent of SQLite, HTTP, filesystem and launchd details. Use the existing ports for infrastructure boundaries. Reuse the generic Exec parser when adding an app that saves Codex Exec logs. Keep app-specific discovery and enrichment separate.

## Protect local data

- Treat Codex, Kraiven and AI Factory files as read-only. Open external SQLite databases read-only with WAL-compatible snapshots. Never open `auth.json`. Extract only allowlisted metadata and counters. Keep prompts, responses, code, commands, tool output and secrets out of storage, diagnostics, fixtures and sync.
- Use synthetic fixtures in `tests/collector.rs`. Its `Fixture::new` redirects default input paths into a temporary directory. Update the fixture whenever a new default source is added. Test HTTP behavior against loopback.
- For manual checks use the checkout binary and a dedicated temporary directory. Copy `config.toml` there and redirect every enabled input to test data or disable it before running `collect`. Pass `--config "$dir/config.toml"`. This isolates the database by its parent directory. Default input paths still point at the user's real data. Even `--dry-run` can initialize storage.
- Keep sync off during local validation. Do not change the installed binary, shell profiles, LaunchAgent or live database unless requested. Scheduler commands target the user's single installed job. Keep `.validation/`, `target/`, databases and private measurements out of Git.

## Preserve usage and attribution

- Stream complete JSONL lines. Retry an unterminated tail on the next run. Commit checkpoints and corresponding events together. Preserve the collector lock, parser state and recovery after interrupted batches.
- Use stable provider-scoped event keys across devices, copies, revisions and moves. Filesystem identity accelerates discovery. It cannot establish global event identity.
- Prefer owned response records. Use deltas for cumulative counters, handle resets and exclude inherited fork history. Reconcile late responses and overlapping Exec aggregates. Use the `effective` view for totals so retired observations stay excluded.
- Cached input is part of input. Reasoning is part of output. Use checked integer arithmetic and preserve valid provider totals. Keep prices versioned and sourced. Leave unverified costs unknown.
- Distinguish the thread creator from the app and account used for a turn. Generic runtime markers such as `codex_exec` alone yield `Unknown`. Retain raw originators and runtime. Preserve specific client names, explicit aliases, application logs, Kraiven turn evidence and exclusive-home mappings.
- Keep `apps list`, `apps get` and `apps detect` read-only. Detection samples bounded data. Removing an app mapping must preserve source files and observed usage.

## Compatibility and verification

- Add numbered SQL migrations in `migrations/` and register them in `src/adapters/sqlite.rs`. Preserve existing device and event identities. Test both a fresh database and an upgrade. Give new config fields backward-compatible defaults and preserve user comments when editing TOML.
- Review the explicit export and sync projection in `src/adapters/report.rs` when changing fields. Queue corrections and retirements transactionally. Keep network requests outside database transactions.
- For ingestion changes, test a repeat collection, incremental append and rebuild. Compare event keys and totals. Exercise late evidence, duplicates and recovery where relevant. Add a regression test for each corrected behavior.
- Run these checks from the repository root for Rust changes using stable Rust and the committed lockfile.

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --release --locked
```

For packaging changes, run `./scripts/build-dmg.sh` on macOS with Xcode Command Line Tools. The script verifies the signature and image under `target/dist/`. The default ad hoc signature is for local testing. Verify that upgrades preserve the interval, paused state, configuration and device identity when changing installation behavior.

Update the relevant documentation when behavior changes. Report the checks performed and distinguish synthetic tests, real-data validation and macOS installation tests.
