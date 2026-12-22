use rusqlite::Connection;
use serde_json::{Value as V, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;
const BIN: &str = env!("CARGO_BIN_EXE_raventrace-collector");
struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let d = Self(tempfile::tempdir().unwrap());
        fs::create_dir(d.path("sessions")).unwrap();
        let s = include_str!("../config.toml")
            .replace("~/.codex", d.0.path().to_str().unwrap())
            .replace(
                "~/Library/Application Support/dev.kraiven.desktop",
                d.path("kraiven").to_str().unwrap(),
            );
        fs::write(d.path("config.toml"), s).unwrap();
        d
    }
    fn path(&self, p: &str) -> PathBuf {
        self.0.path().join(p)
    }
    fn file(&self) -> PathBuf {
        self.path("sessions/rollout-x.jsonl")
    }
    fn db(&self) -> Connection {
        Connection::open(self.path("collector.sqlite")).unwrap()
    }
    fn go(&self, args: &str) -> Output {
        Command::new(BIN)
            .arg("--config")
            .arg(self.path("config.toml"))
            .arg("--json")
            .args(args.split_whitespace())
            .output()
            .unwrap()
    }
    fn run(&self, args: &str) -> V {
        let o = self.go(args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn append(&self, s: &str) {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file())
            .unwrap()
            .write_all(s.as_bytes())
            .unwrap()
    }
    fn change(&self, old: &str, new: &str) {
        let p = self.path("config.toml");
        let s = fs::read_to_string(&p).unwrap();
        fs::write(p, s.replace(old, new)).unwrap()
    }
    fn total(&self) -> i64 {
        self.run("status")["total_tokens"].as_i64().unwrap_or(0)
    }
}
fn line(k: &str, v: V) -> String {
    format!(
        "{}\n",
        json!({"type":k,"timestamp":"2026-12-20T01:02:03Z","payload":v})
    )
}
fn meta() -> String {
    line(
        "session_meta",
        json!({"id":"a","originator":"codex-tui","base_instructions":"PRIVATE","git":{"repository_url":"https://PRIVATE@github.com/org/repo.git?PRIVATE"}}),
    )
}
fn context(t: &str) -> String {
    line(
        "turn_context",
        json!({"turn_id":t,"model":"gpt-5.4","effort":"high"}),
    )
}
fn modern(id: &str, t: &str) -> String {
    line(
        "token_usage_record",
        json!({"thread_id":"a","response_id":id,"turn_id":t,"usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":5,"reasoning_output_tokens":3,"total_tokens":15}}),
    )
}
fn counter(i: i64) -> String {
    line(
        "event_msg",
        json!({"type":"token_count","info":{"total_token_usage":{"input_tokens":i},"last_token_usage":{"input_tokens":2}},"rate_limits":{"plan_type":"team"}}),
    )
}
#[test]
fn modern_privacy_cost_and_export() {
    let d = Fixture::new();
    d.append(
        &(meta()
            + &context("t")
            + &modern("r", "t")
            + &line("response_item", json!({"content":"PRIVATE"}))),
    );
    assert_eq!(d.run("collect --dry-run")["imported"], 1);
    assert_eq!(d.total(), 0);
    d.run("run");
    let e = d.run("export --format json");
    let x = &e[0];
    assert_eq!(x["repository"], "github.com/org/repo");
    assert_eq!(x["uncached_input_tokens"], 6);
    assert_eq!(x["non_reasoning_output_tokens"], 2);
    assert_eq!(x["cost_pico"], 91000000);
    assert_eq!(x["account"], V::Null);
    assert!(
        !String::from_utf8_lossy(&fs::read(d.path("collector.sqlite")).unwrap())
            .contains("PRIVATE")
    );
    assert_eq!(
        d.run("stats --group-by app,model --app codex-tui --all-time")[0]["total_tokens"],
        15
    );
    for f in ["csv", "jsonl"] {
        let o = d.go(&format!("export --format {f}"));
        assert!(o.status.success());
        assert!(!String::from_utf8_lossy(&o.stdout).contains("PRIVATE"))
    }
    let p = d.path("pricing.toml");
    fs::write(
        &p,
        fs::read_to_string(&p).unwrap().replace("\"2.5\"", "\"3\""),
    )
    .unwrap();
    d.run("recalculate-costs");
    assert_eq!(d.run("export --format json")[0]["cost_pico"], 94000000);
}
#[test]
fn history_incremental_reset_and_late_modern() {
    let d = Fixture::new();
    d.append(&(meta() + &context("x") + &counter(10) + &counter(10)));
    d.run("collect");
    assert_eq!(d.total(), 10);
    d.append(
        &(counter(20)
            + &counter(3)
            + &line("event_msg", json!({"type":"token_count","info":null}))),
    );
    d.run("collect");
    assert_eq!(d.total(), 22);
    d.append(&(modern("r", "x") + &context("y") + &counter(7)));
    d.run("collect");
    assert_eq!(d.total(), 19);
    assert_eq!(d.run("collect")["bytes"], 0);
    d.run("rebuild");
    assert_eq!(d.total(), 19);
    assert_eq!(d.run("status")["events"], 2)
}
#[test]
fn partial_corrupt_truncate_replace_move_archive() {
    let d = Fixture::new();
    let s = modern("r", "x");
    d.append(&(meta() + &s[..20]));
    assert_eq!(d.run("collect")["incomplete"], 1);
    d.append(&s[20..]);
    d.run("collect");
    assert_eq!(d.total(), 15);
    d.append("bad\n");
    assert_eq!(d.go("collect").status.code(), Some(2));
    fs::write(d.file(), meta() + &modern("s", "x")).unwrap();
    d.run("collect");
    assert_eq!(d.total(), 30);
    fs::create_dir(d.path("archived_sessions")).unwrap();
    fs::rename(d.file(), d.path("archived_sessions/rollout-x.jsonl")).unwrap();
    assert_eq!(d.run("collect")["processed"], 0);
    d.append(&(meta() + &modern("z", "t")));
    d.run("collect");
    assert_eq!(d.total(), 45);
    assert_eq!(d.run("sources")["archived"], 1)
}
#[cfg(unix)]
#[test]
fn shared_storage_revisions_two_devices() {
    let d = Fixture::new();
    let b = Fixture::new();
    let s = meta() + &modern("r", "x");
    d.append(&s);
    b.append(&s);
    fs::hard_link(d.file(), d.path("sessions/rollout-h.jsonl")).unwrap();
    std::os::unix::fs::symlink(d.path("sessions"), d.path("sessions/cycle")).unwrap();
    fs::write(d.path("sessions/rollout-x_y.jsonl"), s + &modern("s", "y")).unwrap();
    assert_eq!(d.run("collect")["duplicates"], 2);
    b.run("collect");
    assert_eq!(d.total(), 30);
    let a = d.run("export --format json");
    let other = b.run("export --format json");
    assert_eq!(a[0]["event_id"], other[0]["event_id"]);
    assert_ne!(a[0]["device_id"], other[0]["device_id"]);
}
#[test]
fn historical_mixed_explicit_turn_and_conflicts() {
    let d = Fixture::new();
    d.append(&(line("session_meta",json!({"id":"a","creator_account_id":"first"}))+&context("one")+&modern("r","one")+&line("turn_context",json!({"turn_id":"two","account_id":"second","originator":"orca_desktop","model":"new"}))+&modern("s","two")));
    d.run("collect");
    let h = json!({"schema_version":1,"thread_id":"a","method":"mixed_by_turn","turn_accounts":{"one":{"account_id":"third","profile":"Team"},"two":{"account_id":"third","profile":"Team"}}});
    fs::write(d.path("usage-attribution.jsonl"), h.to_string()).unwrap();
    d.run("reattribute");
    let a = d.run("export --format json");
    assert_eq!(a[0]["account"], "Team");
    assert_eq!(a[1]["account"], "second");
    assert_eq!(a[1]["application"], "Orca");
    assert_eq!(a[1]["model"], "new");
    assert_eq!(d.run("status")["conflicts"], 2)
}
#[test]
fn nested_agents_kraiven_and_fork_ownership() {
    let d = Fixture::new();
    let profile = uuid::Uuid::new_v4().to_string();
    let p = d.path(&format!("kraiven/profiles/{profile}"));
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join(".kraiven-usage-turns"), "t\n").unwrap();
    fs::write(d.path("kraiven/workspace.json"),json!({"accounts":[{"label":"A","id":profile}],"projects":[{"id":"P","name":"Demo","path":"/tmp/demo"}],"chats":[{"id":"a","projectId":"P"}]}).to_string()).unwrap();
    d.append(&(meta() + &context("t") + &modern("r", "t")));
    for (id, parent) in [("b", "a"), ("c", "b")] {
        fs::write(
            d.path(&format!("sessions/rollout-{id}.jsonl")),
            line(
                "session_meta",
                json!({"id":id,"parent_thread_id":parent,"forked_from_id":"a"}),
            ) + &context("t")
                + &counter(2)
                + &modern("foreign", "t")
                + &line("turn_context", json!({"turn_id":id,"root_turn_id":"t"}))
                + &counter(8),
        )
        .unwrap()
    }
    d.run("collect");
    assert_eq!(d.total(), 27);
    let a = d.run("stats --group-by depth --app kraiven --account A");
    assert_eq!(a.as_array().unwrap().len(), 3);
    assert_eq!(d.run("projects")[0]["project"], "Demo");
}
#[test]
fn recover_dirty_lock_backfill_and_plan() {
    let d = Fixture::new();
    d.append(&(meta() + &counter(2)));
    d.run("init");
    let lock = fs::File::open(d.path("collector.lock")).unwrap();
    lock.lock().unwrap();
    assert!(!d.go("collect").status.success());
    drop(lock);
    d.run("backfill --from 2027-01-01");
    assert_eq!(d.total(), 0);
    fs::write(d.path("usage-attribution.jsonl"), "bad").unwrap();
    assert!(!d.go("collect").status.success());
    assert_eq!(d.total(), 0);
    fs::remove_file(d.path("usage-attribution.jsonl")).unwrap();
    d.change(
        "[attribution.plan_aliases]",
        "[attribution.plan_aliases]\nteam='Custom'",
    );
    assert_eq!(d.run("collect")["bytes"], 0);
    assert_eq!(d.total(), 2);
    assert_eq!(d.run("accounts")[0]["account"], "Custom")
}
#[test]
fn offline_partial_ack_retry_and_correction() {
    let d = Fixture::new();
    d.append(&(meta() + &modern("r", "x") + &modern("s", "x")));
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    d.change("enabled = false", "enabled = true");
    d.change("keychain", "none");
    d.change("endpoint = \"\"", "endpoint = 'http://127.0.0.1:1'");
    assert!(!d.go("run").status.success());
    assert_eq!(d.total(), 30);
    d.change("127.0.0.1:1", &addr.to_string());
    let task = std::thread::spawn(move || {
        for n in 0..4 {
            let (mut stream, _) = server.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut len = 0;
            loop {
                let mut s = String::new();
                reader.read_line(&mut s).unwrap();
                if s == "\r\n" {
                    break;
                }
                if let Some(v) = s.to_lowercase().strip_prefix("content-length: ") {
                    len = v.trim().parse().unwrap()
                }
            }
            let mut buf = vec![0; len];
            reader.read_exact(&mut buf).unwrap();
            let v: V = serde_json::from_slice(&buf).unwrap();
            let events = v["events"].as_array().unwrap();
            assert_eq!(events.len(), [2, 2, 1, 2][n]);
            assert!(!v.to_string().contains("PRIVATE"));
            if n == 3 {
                assert_eq!(events[0]["revision"], 2)
            }
            let body = if n == 1 {
                json!({"accepted":[events[0]["event_id"]]})
            } else {
                json!({"accepted_all":true})
            }
            .to_string();
            let code = if n == 0 {
                "429 Too Many Requests"
            } else {
                "200 OK"
            };
            write!(stream,"HTTP/1.1 {code}\r\nRetry-After: 60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    assert!(!d.go("sync --retry").status.success());
    assert_eq!(d.run("sync")["sent"], 0);
    assert!(!d.go("sync --retry").status.success());
    assert_eq!(d.run("sync --status")["pending_sync"], 1);
    assert_eq!(d.run("sync --retry")["sent"], 1);
    d.change(
        "[attribution.projects]",
        "[attribution.projects]\na='renamed'",
    );
    d.run("reattribute");
    assert_eq!(d.run("sync")["sent"], 2);
    task.join().unwrap();
    assert_eq!(
        d.db()
            .query_row(
                "select count(*) from sync_outbox where pending=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}
#[test]
fn subagent_replay_and_unknown_records() {
    let d = Fixture::new();
    d.append(
        &(line(
            "session_meta",
            json!({"id":"fork","parent_thread_id":"p","forked_from_id":"p"}),
        ) + &context("parent")
            + &counter(1000000)
            + &line(
                "event_msg",
                json!({"type":"task_started","turn_id":"synthetic"}),
            )
            + &counter(1000010)
            + &context("own")
            + &counter(1000023)
            + &line("future", json!({}))),
    );
    assert_eq!(d.run("collect")["unknown"], 1);
    assert_eq!(d.total(), 13)
}
#[test]
fn archived_history_and_manual_group() {
    let d = Fixture::new();
    let h = d.path("extra");
    fs::create_dir_all(h.join("archived_sessions")).unwrap();
    fs::write(
        h.join("archived_sessions/rollout-z.jsonl"),
        meta() + &counter(3),
    )
    .unwrap();
    fs::write(
        d.path("usage-attribution.jsonl"),
        json!({"schema_version":1,"thread_id":"a","method":"account_id_log","account_id":"Team"})
            .to_string(),
    )
    .unwrap();
    d.change(
        "[attribution.projects]",
        "[attribution.projects]\n'github.com/org/repo'='Demo'",
    );
    d.run("collect");
    assert_eq!(d.total(), 0);
    d.run(
        "backfill --source PLACEHOLDER"
            .replace("PLACEHOLDER", h.to_str().unwrap())
            .as_str(),
    );
    let e = d.run("export --format json");
    assert_eq!(e[0]["project"], "Demo");
    assert_eq!(e[0]["account"], "Team");
}
#[test]
fn turnless_counters_and_foreign_response() {
    let d = Fixture::new();
    d.append(
        &(meta()
            + &counter(2)
            + &counter(6)
            + &modern("wrong", "z").replace("\"thread_id\":\"a\"", "\"thread_id\":\"b\"")),
    );
    d.run("collect");
    assert_eq!(d.total(), 6);
}
#[test]
fn state_wal_and_specific_root() {
    let d = Fixture::new();
    let db = Connection::open(d.path("state_123.sqlite")).unwrap();
    db.execute_batch("pragma journal_mode=wal;create table projects(id,name);create table project_roots(project_id,path);insert into projects values('a','Root'),('b','Child'),('c','Wrong');insert into project_roots values('a','/tmp/demo'),('b','/tmp/demo/sub'),('c','/tmp/demo/sub/d');").unwrap();
    d.append(&(line("session_meta", json!({"id":"a","cwd":"/tmp/demo/sub/dir"})) + &counter(2)));
    d.run("collect");
    assert_eq!(d.run("projects")[0]["project"], "Child")
}
#[test]
fn same_inode_rewrite_then_append_and_cycle() {
    let d = Fixture::new();
    d.append(
        &(line("session_meta", json!({"id":"a","parent_thread_id":"b"})) + &modern("old", "t")),
    );
    d.run("collect");
    fs::write(
        d.file(),
        line("session_meta", json!({"id":"b","parent_thread_id":"a"}))
            + &context("new")
            + &counter(10),
    )
    .unwrap();
    d.run("collect");
    assert_eq!(d.total(), 25);
    d.append(&counter(15));
    d.run("collect");
    assert_eq!(d.total(), 30);
}
#[test]
fn last_only_recovery_preserves_baseline() {
    let d = Fixture::new();
    d.append(
        &(meta()
            + &counter(5)
            + &line(
                "event_msg",
                json!({"type":"token_count","info":{"last_token_usage":{"input_tokens":2}}}),
            )
            + &counter(11)),
    );
    d.run("collect");
    assert_eq!(d.total(), 11);
}
#[test]
fn revision_late_modern_retires_sent_counter() {
    let d = Fixture::new();
    d.append(&(meta() + &context("t") + &counter(8)));
    d.run("collect");
    d.db()
        .execute(
            "UPDATE sync_outbox SET pending=0,last_sync=CURRENT_TIMESTAMP",
            [],
        )
        .unwrap();
    fs::write(
        d.path("sessions/rollout-revision_a.jsonl"),
        meta() + &modern("late", "t"),
    )
    .unwrap();
    d.run("collect");
    assert_eq!(d.total(), 15);
    assert_eq!(d.run("status")["pending_sync"], 2);
    assert_eq!(
        d.db()
            .query_row(
                "select revision from sync_outbox join usage_events on id=event_id where active=0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    )
}

#[test]
fn public_help_and_legacy_entry_points() {
    let output = Command::new(BIN).arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    let shown = |cmd: &str| {
        help.lines()
            .any(|l| l.split_whitespace().next() == Some(cmd))
    };
    for cmd in ["start", "stop", "restart", "status", "collect", "uninstall"] {
        assert!(shown(cmd))
    }
    for cmd in ["init", "install", "run"] {
        assert!(!shown(cmd));
        assert!(
            Command::new(BIN)
                .args([cmd, "--help"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let d = Fixture::new();
    for args in [
        "restart --interval 0",
        "sync --status --retry",
        "collect --sync --dry-run",
    ] {
        assert_eq!(d.go(args).status.code(), Some(2));
    }
    assert_eq!(d.run("collect --sync")["processed"], 0);
}

#[test]
fn status_works_during_collection() {
    let d = Fixture::new();
    d.run("init");
    let file = fs::File::open(d.path("collector.lock")).unwrap();
    file.lock().unwrap();
    let result = d.run("status");
    assert_eq!(result["installed"], result["status"] != "not_installed");
    assert!(["not_installed", "stopped", "running"].contains(&result["status"].as_str().unwrap()));
    assert_eq!(d.run("sync --status")["pending_sync"], 0);
}

#[test]
fn controls_do_not_create_an_installation() {
    let d = Fixture::new();
    for action in ["start", "stop", "restart"] {
        let result = Command::new(BIN)
            .env("HOME", d.0.path())
            .arg("--config")
            .arg(d.path("config.toml"))
            .arg(action)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("not installed"));
    }
    assert!(!d.path("collector.sqlite").exists());
    let out = Command::new(BIN)
        .env("HOME", d.0.path())
        .arg("--config")
        .arg(d.path("config.toml"))
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<V>(&out.stdout).unwrap()["status"],
        "not_installed"
    );
}

#[test]
fn interval_updates_preserve_config_comments() {
    let d = Fixture::new();
    let p = d.path("config.toml");
    d.change(
        "interval_seconds = 300",
        "interval_seconds = 300 # my schedule",
    );
    let old = fs::read_to_string(&p).unwrap();
    assert!(raventrace_collector::config::set_interval(&p, 0).is_err());
    raventrace_collector::config::set_interval(&p, 600).unwrap();
    assert_eq!(
        fs::read_to_string(p).unwrap(),
        old.replace("300 # my schedule", "600 # my schedule")
    );
}
