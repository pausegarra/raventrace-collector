# RavenTrace Collector

A local, one-shot Rust CLI for Codex usage on Apple Silicon and Windows x64. It imports active and archived rollouts and Codex Exec usage into SQLite and runs offline. Remote sync defaults to off. This repository contains the collector only.

## Install on macOS

1. Download the Apple Silicon DMG from [GitHub Releases](https://github.com/pausegarra/raventrace-collector/releases/latest) and open it.
2. Double-click **RavenTrace Installer** and select **Install**. The first collection starts automatically. Leave a moment for a large import to finish.
3. Eject the disk image and open a **new Terminal window**.

```sh
raventrace-collector status
raventrace-collector collect
raventrace-collector stats --group-by app
```

The installer includes the executable and SQLite. No administrator access, Rust toolchain or extra package manager is required. Reopen the installer to update or uninstall. An update preserves the existing configuration, history, interval and paused state.

The CLI lives at `~/Library/Application Support/RavenTrace/bin/raventrace-collector` with a link in `~/.local/bin`. When the installer's PATH lacks that directory it adds a guarded entry to the user's shell profile. It supports the default macOS zsh setup, Bash login profiles and Fish. Finder can have a different PATH from Terminal. The command keeps a record of the profiles it touched and removes its own entry on uninstall. Custom shell startup paths may require adding `~/.local/bin` manually.

## Install on Windows x64

Download the Windows **Setup.exe** from [GitHub Releases](https://github.com/pausegarra/raventrace-collector/releases/latest) and run it under your normal account. The installer writes to `%LOCALAPPDATA%\RavenTrace\bin`, updates the user PATH and registers a per-user Windows Task Scheduler job. Open a new terminal and run `raventrace-collector status`. By default it runs every five minutes during an interactive session. Use `stop`, `start` or `restart --interval 600` to control it. Windows requires at least 60 seconds. Use Windows **Installed apps** to remove the program and task. Local history and settings stay under `%LOCALAPPDATA%\RavenTrace`.

The default Codex home is `~/.codex`. Check the integration directories in config.toml before using additional desktop applications on Windows. The sample paths for Kraiven and AI Factory are macOS paths.

## Update an existing installation

```sh
raventrace-collector update --check
raventrace-collector update
```

From 0.5.0 onward the first command checks for a newer stable GitHub Release. The second replaces the running executable for the current platform after checking its size, GitHub SHA-256 digest and version. macOS also checks the code signature. This preserves the device ID, configuration, local data, OS credential store and schedule. Updates only run on request. Older installations need the new installer once. If macOS prompts for Keychain access after an update, verify the application before granting access.

## Connect a device to RavenTrace

1. Run `raventrace-collector status --json` and copy the installation's `device_id`.
2. In the dashboard, open **Devices → Add device**, enter that UUID and a label, and copy the token shown once. Each installation needs its own registration.
3. Run the command shown in the dashboard. Paste the token at the hidden prompt. Never include a token in a shell command, URL or configuration file.

```sh
raventrace-collector login --endpoint https://raventrace.pausegarra.com
raventrace-collector whoami
raventrace-collector sync --status
```

With `login` alone, press Enter at the endpoint prompt to use `http://localhost:8081` on the same computer. Use HTTPS for remote deployments. The endpoint must be the origin, without an API path. Login checks the device UUID, stores the token in macOS Keychain or Windows Credential Manager and enables sync. Both login and identity checks leave usage in the local queue. A running schedule will send pending usage on its next run. A paused schedule stays paused. Run `raventrace-collector sync` to send due events manually.

Large queues upload at up to ten batches per second. For a short HTTP 429 rate limit, the collector waits and retries the same batch once. If the limit persists or the server requests more than five seconds, unsent events remain queued. Check `raventrace-collector sync --status` and let the next scheduled run resume, or run `raventrace-collector sync` after the delay. Already acknowledged events stay acknowledged.

Run `raventrace-collector logout` before removing a device or changing servers. This works offline, disables sync and removes the managed token from the OS credential store. It preserves local history and pending events. Review the queue before changing servers because acknowledged events will not automatically transfer. To invalidate a token, revoke it in **Devices**. After rotating a token, repeat login for the same endpoint. If the API lacks the identity endpoint, update the API first.

## Build from source

Use a current stable Rust toolchain (edition 2024, Rust 1.89 or later) and Xcode Command Line Tools on macOS.

```sh
cargo build --release --locked
./target/release/raventrace-collector install --interval 300
```

Run `./scripts/build-dmg.sh` to build a native-architecture disk image under `target/dist/`. It verifies the app signature and disk image checksum. The default signature is ad hoc for local testing. For external distribution, provide a Developer ID Application identity via `CODESIGN_IDENTITY`, notarize the resulting disk image and staple the ticket before publishing. Gatekeeper can block downloaded builds without notarization.

On Windows x64 use stable Rust with MSVC, Visual Studio C++ Build Tools and Inno Setup 6. Run `./scripts/build-windows.ps1` from PowerShell to produce the installer and standalone update executable in `target/dist`.

## Release automation

Pull requests and main pushes build installers on native Apple Silicon and Windows runners. The Windows job tests setup, an upgrade while paused and removal on a disposable runner with inputs and sync disabled. A numeric tag matching Cargo.toml, such as `0.5.0`, publishes both installers, the two standalone update binaries and SHA256SUMS in a single GitHub Release after both jobs pass. The release job uses the built-in GitHub token. The updater expects the public repository `pausegarra/raventrace-collector`. Protect release tags and restrict write access because checksums and assets share this trust boundary.

The default macOS build uses an ad hoc signature and the Windows package is unsigned. Gatekeeper or SmartScreen may warn or block installation. To enable Developer ID signing and notarization for tags, set the Actions variable `MACOS_SIGNING_IDENTITY` and secrets `MACOS_CERTIFICATE_P12_B64`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` (app-specific). The signing job requires all five secrets once enabled.

## macOS background collection and removal

The user LaunchAgent at `~/Library/LaunchAgents/dev.raventrace.collector.plist` uses absolute arguments, RunAtLoad and StartInterval. It runs once at login and approximately every five minutes. Each run processes pending bytes, attempts enabled sync and exits. Missed intervals need no special replay. Use `update` for binary upgrades. Change the schedule from the CLI. Check `launchctl print gui/$(id -u)/dev.raventrace.collector` and `~/Library/Logs/RavenTrace/collector.log`. Use a GUI login session with read access to the configured homes. No daemon runs between invocations.

```sh
raventrace-collector status
raventrace-collector stop
raventrace-collector collect
raventrace-collector start
raventrace-collector restart --interval 600
```

| Background | JSON status | Meaning |
| --- | --- | --- |
| Running | `running` | launchd has loaded the schedule. The process normally exits between runs |
| Stopped | `stopped` | Installed but unloaded. Manual collection and reports still work |
| Not installed | `not_installed` | The managed executable or LaunchAgent is absent |

`stop` disables the job across logins and unloads it, including any active scheduled run. It does not stop a manual invocation. The next collection resumes from committed checkpoints. `start` enables the job and triggers an immediate run if it was stopped. Repeating either command is safe. `restart` reloads the installed configuration and starts collection, even when previously paused. Its optional interval is a positive number of seconds and is saved in the installed TOML file. These controls target the single user LaunchAgent. An explicit `--config` must match that job.

```sh
raventrace-collector uninstall
# Alternatively, also remove the default RavenTrace database, config, catalog and log
raventrace-collector uninstall --purge
```

The normal uninstall retains local history and device identity. Purge accepts only the default config location. It leaves empty directories, any manually provisioned Keychain entry and custom data directories alone. It never removes provider storage. After uninstall use the build artifact if you need to run another command.

## Configuration

The default data directory is `~/Library/Application Support/RavenTrace`. It holds `collector.sqlite`, a lock, [config.toml](config.toml) and [pricing.toml](pricing.toml). The first invocation creates missing files. Each custom `--config /absolute/path/config.toml` uses its parent as a separate data directory. Use a dedicated directory. There is one installed launchd job per user. Set absolute or home-relative provider paths so scheduled runs see the same inputs.

Start with the included config. Standard discovery uses `~/.codex/{sessions,archived_sessions}` and AI Factory logs when present. Add homes to `providers.codex.additional_homes` for repeated discovery. Disable `integrations.kraiven.enabled` to skip its workspace and profile turn lists. Set `device.name` to distinguish computers. Hostname collection is opt-in. The device UUID lives in the database. Start with a new database on each computer.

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

## Managing apps

```sh
raventrace-collector apps list
raventrace-collector apps get "AI Factory"
raventrace-collector apps get Kraiven --json
raventrace-collector apps get Unknown
raventrace-collector stats --app Unknown --group-by runtime
raventrace-collector apps detect
raventrace-collector apps detect --directory "$HOME/Dev/myagent/logs"
```

`list` combines user mappings, available integrations and previously observed applications. Usage totals come from effective local events. A past application can remain in the list after its directory has gone away. `get` accepts a name or raw originator and includes local directory paths, availability, enabled settings, evidence and the selected config file. Avoid posting this output publicly.

`detect` checks configured, enabled Codex directories and displays evidence already in the collector. Add `--directory` to check just one candidate directory, including an unregistered one. It samples up to 64 files per directory, reading the first 64 KiB of a rollout or the first and last 64 KiB of an Exec log. It examines up to eight levels and 4,096 entries per tree without following nested symlinks. It skips unrelated filenames and never launches an agent. The inspection commands leave configuration and usage unchanged.

* `codex-home` indicates a Codex home containing rollout session metadata. An app-specific originator works as an application name. Add an alias to give it a friendlier name. Use an exclusive home mapping only for storage owned by one app.
* `codex-exec` indicates a thread start and a completed turn with usage. The signatures identify the protocol. For an unregistered directory, supply the application name yourself.
* `rollouts` suggests checking the parent Codex home. `unknown` means that no compatible evidence was found within the sample. Incomplete files and large headers can cause missed detections.

When only a generic mechanism such as Codex Exec, App Server, SDK or MCP is known, usage appears under `Unknown`. Missing application evidence goes into the same group. The raw originator and runtime remain available for diagnosis. A matched application log, a Kraiven turn, a dedicated home or an explicit alias can identify an app. Only alias a shared runtime if you know it belongs to a single application. Distinct client names such as Codex CLI remain separate.

Choose the matching command for your application's storage.

```sh
# Shared Codex home with a distinct originator
raventrace-collector apps add --type originator --originator vendor.editor --name "My Editor"

# Private Codex home containing sessions or archived_sessions
raventrace-collector apps add --type codex-home --directory "$HOME/.myagent/codex" --name MyAgent

# Dedicated directory with saved Codex Exec logs
raventrace-collector apps add --type codex-exec --directory "$HOME/Dev/runner/logs" --name Runner

raventrace-collector collect
raventrace-collector stats --app Runner --all-time
raventrace-collector apps remove Runner
```

Registration requires an existing directory. Repeating the same registration is safe. Overlapping application directories and conflicting aliases are rejected. Changes take effect on the next collection, including reclassification of older events where applicable. `remove` clears every user mapping under that name and keeps files, usage and built-in integrations. An alias or home removal can restore the original attribution. Disable built-in integrations in the config. Run `reattribute` after editing aliases by hand.

## AI Factory and other Codex Exec apps

AI Factory runs ephemeral Codex jobs. Version 0.2.0 automatically reads the local application logs even with an older configuration. Update the installed binary and run the following commands while the schedule is paused or wait for the next collection.

```sh
raventrace-collector sources
raventrace-collector collect
raventrace-collector stats --app "AI Factory" --all-time
raventrace-collector stats --app "AI Factory" --group-by workflow,node
raventrace-collector stats --app "AI Factory" --group-by run,repair
raventrace-collector stats --group-by provider,app,runtime,source
```

The optional integration reads `sessions/<run>/<node>.log`, including numbered repairs. It opens `factory.sqlite3` read-only for workflow, node, repository, configured model and profile. Logs alone can supply usage. A configured profile is medium-confidence evidence. A node start time can represent several attempts. Export includes `timestamp_source` and `model_source` for auditing. Run `collect` after AI Factory metadata changes.

To disable discovery set `enabled = false` in the following table. Add the table if upgrading from an older config. Existing observations stay in the local history.

```toml
[integrations.ai_factory]
enabled = true
data_dir = "~/Library/Application Support/dev.aifactory.desktop"
```

For another app that records newline-delimited `codex exec --json` output, add one entry per dedicated directory. Use a trusted directory containing only logs for that application. The collector recursively searches regular `.jsonl` and `.log` files, skipping rollout names and symlinks. The configured application label identifies the owner. Files must include `thread.started` and `turn.completed` with usage. Arbitrary CLI invocations without saved events cannot be recovered.

```toml
[[providers.codex.exec_logs]]
application = "Example Runner"
directory = "~/Library/Logs/ExampleRunner/codex"
```

Disabling `providers.codex.enabled` also disables both Exec sources. Explicit `backfill --source` selects only the named Codex homes. Export and enabled sync include workflow and node names and IDs, run ID and repair flag. Check names before enabling sync.

## Command guide

All examples below follow `raventrace-collector`. Global flags include `--config`, `--verbose`, `--quiet`, `--json`, `--help` and `--version`. Data goes to stdout and logs to stderr. Exit code 0 indicates success, 1 an operational failure and 2 invalid CLI input or a collection with rejected lines or inaccessible files.

| Command | Purpose |
| --- | --- |
| `start`, `stop`, `restart [--interval 300]` | Control the background schedule |
| `apps list`, `apps get NAME`, `apps detect [--directory PATH]` | Inspect local applications, paths and format evidence |
| `apps add --name NAME --type TYPE ...`, `apps remove NAME` | Manage directory and originator mappings |
| `sources`, `doctor` | Inspect discovery and integrations. Doctor also checks launchd and SQLite |
| `uninstall [--purge]` | Remove the user job and stable binary |
| `collect` | Import locally, including while paused |
| `collect --dry-run` | Preview usage changes. Initialization and device metadata can still be written |
| `collect --sync` | Collect, commit, then send if enabled |
| `backfill [--from 2026-01-01] [--source ~/.codex-next --source ~/.codex-bak]` | Import configured or specified homes once. The date is inclusive UTC. Earlier records still supply counter context. A later unfiltered run can add earlier events |
| `status [--json]`, `accounts`, `projects` | Inspect coverage, queue and grouped totals |
| `stats [--today \| --days 7 \| --all-time]` | Local calendar days including today. Default is all history |
| `stats --group-by app,model --account Work --app kraiven --json` | Combine case-insensitive filters with one or more dimensions |
| `export --format json`, `jsonl`, `csv` | Stream effective events in an explicit field projection |
| `update [--check]` | Install or check for the latest stable GitHub Release |
| `login [--endpoint ORIGIN]` | Verify a device token, save it in the OS credential store and enable sync |
| `whoami` | Verify the token and show the installation UUID, or show local state when signed out |
| `logout` | Disable sync and remove the managed local token |
| `sync [--status \| --retry]` | Show status or drain due events. Retry overrides the wait |
| `reattribute`, `recalculate-costs`, `rebuild` | Refresh derived data or also reread all configured sources. Historical observations remain available even after a rewind |

The installer and older scripts can still invoke `install`, `init` and `run`. These compatibility commands are hidden from the main help. Initialization is automatic and `run` is equivalent to `collect --sync`.

Grouping dimensions are `app`, `account`, `project`, `repository`, `model`, `device`, `day`, `agent`, `role`, `session`, `depth`, `subagent`, `provider`, `runtime`, `source`, `workflow`, `node`, `run` and `repair`. For example, group by `session,subagent` for exclusive primary and child totals and by `session` for the combined total. The agent count covers threads with usage.

## Privacy and operational scope

Only use trusted local provider directories. The parser reads lines and discards content outside the metadata allowlist. It does not open auth.json. Local paths, branch, commit and account evidence stay in the local database. No option enables prompt capture. Export and sync include names, account labels (possibly provider IDs when no alias exists), normalized repository identifiers and session identifiers. Inspect an export and configure safe aliases before enabling sync. The local database is permission-restricted and unencrypted. Protect backups accordingly.

See [implementation and sync protocol](DESIGN.md) and [local validation](VALIDATION.md). To verify a checkout run `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --workspace` and `cargo build --release`. Tests use synthetic events in temporary directories and a loopback HTTP listener.
