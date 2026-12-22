# Local validation — 2026-12-22

Tested on macOS arm64 with Rust 1.100.1. The release executable is an 8 MiB Mach-O arm64 binary. Formatting, Clippy across all targets and features with warnings denied, 3 unit tests, 15 CLI integration tests and an optimized build passed. Integration tests generate synthetic rollouts and use a local HTTP server. Network failure, HTTP 429, partial acknowledgement, retry and corrected revisions were exercised. An external server, live bearer authentication and other operating systems were not tested.

For the launchd smoke test, a temporary user home with spaces and empty input roots was used in the logged-in GUI domain. Bootstrap succeeded at 360 seconds and again at 300 seconds. launchctl reported one completed run with exit code 0 and a 300-second interval. Uninstall preserved the temporary database. Purge subsequently removed it. No test job was left registered.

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
