# Local validation — 2026-12-22

Tested on macOS arm64 with Rust 1.100.1. The release executable is an 8 MiB Mach-O arm64 binary. Formatting, Clippy across all targets and features with warnings denied, 5 unit tests, 19 CLI integration tests and an optimized build passed. Integration tests generate synthetic rollouts and use a local HTTP server. Network failure, HTTP 429, partial acknowledgement, retry and corrected revisions were exercised. An external server, live bearer authentication and other operating systems were not tested.

For the launchd smoke test, a temporary user home with spaces and empty input roots was used in the logged-in GUI domain. Bootstrap succeeded at 360 seconds and again at 300 seconds. launchctl reported one completed run with exit code 0 and a 300-second interval. Uninstall preserved the temporary database. Purge subsequently removed it. No test job was left registered.

For version 0.1.1 the launchd lifecycle was tested in a separate temporary home with a distinct job label. Repeated stops persisted the disabled state in launchd. Manual collection and an installer update left the job paused. Repeated starts, a restart at 600 seconds and a restart from pause succeeded. launchctl confirmed the new interval and exit code 0. Status while holding the collection lock and interval updates with TOML comments are covered by CLI tests.

## Disk image

The arm64 DMG passed `hdiutil verify` and the mounted app and helper passed `codesign --verify --deep --strict`. The embedded helper installed into an isolated home with spaces using a minimal PATH. A fresh zsh found the command, collected against empty roots and reinstalled at a new interval. The job exited successfully. Uninstall removed the link and managed PATH line while preserving configuration and other shell edits. The graphical buttons and Gatekeeper behavior on another Mac have not been tested.

## Comparing results

Use a fresh data directory and keep synchronization disabled. Record the input bytes, elapsed time, maximum resident memory, database size and import report. Store benchmark output privately as it describes local usage.

With unchanged sources, the second run should read zero rollout bytes. Rebuilding should add zero events and preserve token totals. Compare event keys as well as counts when investigating differences. Run a separate backfill on a copy of the database to measure overlap between additional homes. Use only aliases verified for your environment.

## Reproduce

```sh
bin=target/release/raventrace-collector
dir=$(mktemp -d)
config="$dir/config.toml"
/usr/bin/time -l "$bin" --config "$config" collect --json
/usr/bin/time -l "$bin" --config "$config" collect --json
"$bin" --config "$config" status --json
stat -f '%z' "$dir/collector.sqlite"
"$bin" --config "$config" rebuild --json
"$bin" --config "$config" status --json
```

Check for new bytes before comparing totals. Background usage can change live inputs during a benchmark.

## 0.2.0 on macOS arm64

Formatting, Clippy with warnings denied, five unit tests, 26 CLI integration tests and a release build passed. The new tests cover Exec retries, partial writes, copied logs, repair files, overflow, privacy, missing and late metadata, profile aliases, a v1 upgrade, aggregate pricing and overlap with rollouts in either order.

An isolated local import of AI Factory logs matched an independent pass by thread across input, cached input, output and reasoning. The unchanged pass read zero log bytes. A forced rebuild recognized every observation and added none. For reproduction, set the Codex home and attribution file to empty test locations, disable Kraiven and keep the AI Factory directory enabled. Compare the number of completed turns with usage, including retries, to the event count. Track the number of distinct thread IDs separately.

The arm64 disk image passed checksum and mounted signature verification. Updating a paused installation preserved the schedule state, configuration, device UUID and previous token totals by event key. SQLite integrity and foreign key checks passed. Sync stayed off. Detailed local metrics remain outside version control.

## 0.3.0 on macOS arm64

Formatting, Clippy, five unit tests, 32 integration tests and a release build passed. Application management tests cover read-only inspection, bounded probes, aliases, exclusive homes, shared copies, paths with spaces, conflicting registrations, config comments, locking and retention after removal. The disk image checksum and mounted signature verified. The installed CLI listed local apps and inspected both built-in integrations. The paused job, interval, configuration, sync setting, device ID, last collection and usage totals remained unchanged.
