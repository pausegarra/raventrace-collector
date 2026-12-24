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
            .replace(
                "~/Library/Application Support/dev.aifactory.desktop",
                d.path("factory").to_str().unwrap(),
            )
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

fn exec_log(id: &str) -> String {
    format!(
        "{}\n{}\n{}\n",
        json!({"type":"thread.started","thread_id":id}),
        json!({"type":"turn.started"}),
        json!({"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,
            "cache_write_input_tokens":1,"output_tokens":5,"reasoning_output_tokens":3}})
    )
}

fn factory_dir(d: &Fixture) -> PathBuf {
    let dir = d.path("factory/sessions/run1");
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn factory_db(d: &Fixture) -> Connection {
    let db = Connection::open(d.path("factory/factory.sqlite3")).unwrap();
    db.execute_batch(r#"
        PRAGMA journal_mode=WAL;
        CREATE TABLE runs(id TEXT,json TEXT,flow TEXT);
        CREATE TABLE nodes(run_id TEXT,node_id TEXT,json TEXT);
        CREATE TABLE agent_accounts(id TEXT,json TEXT);
        INSERT INTO runs VALUES('run1','{"url":"https://PRIVATE@github.com/org/repo/issues/1?PRIVATE","repository":"org/repo","started_at":"2026-12-19T00:00:00Z"}',
        '{"id":"flow1","name":"Review","nodes":[{"id":"lint","name":"Lint","prompt":"PRIVATE","model":"gpt-5.4","effort":"high","codex_account_id":"profile1"}]}');
        INSERT INTO nodes VALUES('run1','lint','{"agent":"codex","session_id":"last","started_at":"2026-12-20T01:00:00+01:00"}');
        INSERT INTO agent_accounts VALUES('profile1','{"label":"Team","other":"PRIVATE"}');
    "#).unwrap();
    db
}

#[test]
fn factory_attempts_repairs_privacy_and_workflow() {
    let d = Fixture::new();
    let dir = factory_dir(&d);
    let db = factory_db(&d);
    let noise = "PRIVATE\n{\"type\":\"item.completed\",\"item\":{\"text\":\"PRIVATE\"}}\n";
    fs::write(
        dir.join("lint.log"),
        format!("{noise}{}{}{}", exec_log("first"), noise, exec_log("last")),
    )
    .unwrap();
    fs::write(dir.join("lint.repair-1.log"), exec_log("repair")).unwrap();
    fs::write(
        dir.join("other.log"),
        "{\"type\":\"result\",\"usage\":{\"output_tokens\":90}}\n",
    )
    .unwrap();
    for suffix in ["prompt.txt", "schema.json", "result.json", "jsonl"] {
        fs::write(dir.join(format!("lint.{suffix}")), exec_log("unrelated")).unwrap();
    }
    assert_eq!(d.run("sources")["ai_factory_logs"], 3);
    assert_eq!(d.run("collect --dry-run")["imported"], 3);
    assert_eq!(d.total(), 0);
    assert_eq!(d.run("collect")["imported"], 3);
    let v = d.run("export --format json");
    assert_eq!(
        v.as_array()
            .unwrap()
            .iter()
            .filter(|x| x["repair"] == 1)
            .count(),
        1
    );
    for e in v.as_array().unwrap() {
        assert_eq!(e["application"], "AI Factory");
        assert_eq!(e["application_method"], "application_log");
        assert_eq!(e["application_confidence"], "high");
        assert_eq!(e["provider"], "codex");
        assert_eq!(e["runtime"], "codex_exec");
        assert_eq!(e["source_format"], "exec_jsonl");
        assert_eq!(e["account"], "Team");
        assert_eq!(e["account_method"], "factory_profile");
        assert_eq!(e["confidence"], "medium");
        assert_eq!(e["repository"], "github.com/org/repo");
        assert_eq!(e["project"], "github.com/org/repo");
        assert_eq!(e["model_source"], "node_config");
        assert_eq!(e["timestamp_source"], "node_start");
        assert_eq!(e["occurred_at"], "2026-12-20T00:00:00.000000000Z");
        assert_eq!(e["total_tokens"], 15);
        assert_eq!(e["uncached_input_tokens"], 6);
        assert_eq!(e["non_reasoning_output_tokens"], 2);
    }
    let out = Command::new(BIN)
        .arg("--config")
        .arg(d.path("config.toml"))
        .args([
            "stats",
            "--app",
            "AI Factory",
            "--all-time",
            "--group-by",
            "workflow,node,run",
            "--json",
        ])
        .output()
        .unwrap();
    let stats: V = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stats[0]["workflow"], "Review");
    assert_eq!(stats[0]["node"], "Lint");
    assert_eq!(stats[0]["run_id"], "run1");
    assert_eq!(stats[0]["total_tokens"], 45);
    assert_eq!(d.run("collect")["bytes"], 0);
    assert_eq!(d.run("rebuild")["duplicates"], 3);
    assert_eq!(d.total(), 45);
    let local = fs::read(d.path("collector.sqlite")).unwrap();
    assert!(!String::from_utf8_lossy(&local).contains("PRIVATE"));
    assert_eq!(
        db.query_row("SELECT count(*) FROM nodes", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn exec_incremental_retries_copies_and_failures() {
    let d = Fixture::new();
    let logs = d.path("logs");
    fs::create_dir(&logs).unwrap();
    let path = logs.join("exec.jsonl");
    let start = exec_log("job");
    fs::write(&path, &start[..start.len() - 2]).unwrap();
    assert_eq!(d.run("collect")["files"], 0);
    d.change("[attribution.projects]",&format!("[attribution.projects]\n[[providers.codex.exec_logs]]\napplication='Custom'\ndirectory='{}'",logs.display()));
    assert_eq!(d.run("collect")["incomplete"], 1);
    assert_eq!(d.total(), 0);
    let end = r#"{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}
{"type":"turn.started"}
{"type":"turn.failed"}
{"type":"turn.started","turn_id":"turn3"}
{"type":"turn.completed","usage":null}
{"type":"turn.completed","model":"gpt-5.4","timestamp":"2026-12-20T00:00:00Z","usage":{"input_tokens":11,"output_tokens":6}}
{"type":"thread.started","thread_id":"empty"}
{"type":"turn.started"}
"#;
    let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
    write!(f, "}}\n{end}").unwrap();
    assert_eq!(d.run("collect")["imported"], 2);
    fs::copy(&path, logs.join("copy.log")).unwrap();
    assert_eq!(d.run("collect")["duplicates"], 2);
    assert_eq!(d.run("stats --app Custom")[0]["total_tokens"], 32);
    let e = d.run("export --format json");
    assert_eq!(e[0]["timestamp_source"], "file_mtime");
    assert_eq!(e[1]["timestamp_source"], "event");
    assert_eq!(e[1]["turn_id"], "turn3");
    assert_eq!(e[1]["model_source"], "event");
    assert_eq!(e[1]["account"], V::Null);
    assert_eq!(d.run("collect")["bytes"], 0);
}

#[test]
fn factory_late_metadata_alias_and_disabled() {
    let d = Fixture::new();
    let dir = factory_dir(&d);
    fs::write(dir.join("lint.log"), exec_log("first")).unwrap();
    d.change(
        "[integrations.ai_factory]\nenabled = true",
        "[integrations.ai_factory]\nenabled = false",
    );
    assert_eq!(d.run("collect")["files"], 0);
    d.change(
        "[integrations.ai_factory]\nenabled = false",
        "[integrations.ai_factory]\nenabled = true",
    );
    assert_eq!(
        d.run(&format!("backfill --source {}", d.0.path().display()))["files"],
        0
    );
    assert_eq!(d.run("collect")["imported"], 1);
    let before = d.run("export --format json");
    assert_eq!(before[0]["model"], V::Null);
    let db = factory_db(&d);
    assert_eq!(d.run("collect")["duplicates"], 1);
    let after = d.run("export --format json");
    assert_eq!(after[0]["event_id"], before[0]["event_id"]);
    assert_eq!(after[0]["account"], "Team");
    assert_eq!(after[0]["project"], "github.com/org/repo");
    assert_eq!(after[0]["model"], "gpt-5.4");
    assert_eq!(after[0]["timestamp_source"], "node_start");
    db.execute(
        "UPDATE agent_accounts SET json='{\"label\":\"PRIVATE@example.org\"}'",
        [],
    )
    .unwrap();
    d.run("collect");
    assert!(
        !d.run("export --format json")
            .to_string()
            .contains("PRIVATE")
    );
    d.change(
        "[attribution.account_aliases]",
        "[attribution.account_aliases]\nprofile1='Renamed'",
    );
    d.run("reattribute");
    assert_eq!(d.run("stats --account Renamed")[0]["total_tokens"], 15);
}

#[test]
fn exec_reconciles_matching_rollout_in_either_order() {
    for exec_first in [true, false] {
        let d = Fixture::new();
        let path = factory_dir(&d).join("lint.log");
        let roll = meta() + &context("t") + &modern("resp", "t");
        if exec_first {
            fs::write(&path, exec_log("a")).unwrap();
            d.run("collect");
            d.append(&roll);
        } else {
            d.append(&roll);
            d.run("collect");
            fs::write(&path, exec_log("a")).unwrap();
        }
        d.run("collect");
        let events = d.run("export --format json");
        assert_eq!(events.as_array().unwrap().len(), 1);
        assert_eq!(events[0]["response_id"], "resp");
        assert_eq!(events[0]["application"], "AI Factory");
        assert_eq!(events[0]["runtime"], "codex_exec");
        assert_eq!(events[0]["run_id"], "run1");
        d.append(&(context("next") + &modern("other", "next")));
        d.run("collect");
        assert_eq!(d.total(), 30);
        assert_eq!(d.run("status")["reconciled"], 1);
    }
}

#[test]
fn migrate_v1_with_old_configuration() {
    let d = Fixture::new();
    let db = d.db();
    db.execute_batch(include_str!("../migrations/001.sql"))
        .unwrap();
    db.execute("insert into devices(id) values('old-device')", [])
        .unwrap();
    let old=include_str!("../config.toml").replace("[integrations.ai_factory]\nenabled = true\ndata_dir = \"~/Library/Application Support/dev.aifactory.desktop\"","");
    let c: raventrace_collector::config::Config = toml::from_str(&old).unwrap();
    assert!(c.integrations.ai_factory.enabled && c.providers.codex.exec_logs.is_empty());
    assert_eq!(d.run("init")["sqlite"], "ok");
    assert_eq!(d.run("status")["device_id"], "old-device");
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn exec_matches_explicit_turn_without_absorbing_other_turns() {
    let d = Fixture::new();
    let dir = factory_dir(&d);
    let logged = exec_log("a").replace(
        r#""type":"turn.started""#,
        r#""type":"turn.started","turn_id":"t""#,
    );
    fs::write(dir.join("lint.log"), logged).unwrap();
    d.run("collect");
    d.db()
        .execute("UPDATE sync_outbox SET pending=0", [])
        .unwrap();
    d.append(
        &(meta()
            + &context("t")
            + &modern("resp-1", "t")
            + &modern("resp-2", "t")
            + &context("other")
            + &modern("resp-3", "other")),
    );
    d.run("collect");
    assert_eq!(d.total(), 45);
    assert_eq!(d.run("stats --app codex-tui")[0]["total_tokens"], 15);
    assert_eq!(d.run("stats --group-by runtime")[0]["total_tokens"], 30);
    assert_eq!(d.run("status")["pending_sync"], 4);
    d.run("rebuild");
    assert_eq!(d.total(), 45);
}

#[test]
fn exec_does_not_apply_request_premium_to_aggregate_and_checks_usage() {
    let d = Fixture::new();
    let dir = factory_dir(&d);
    let _db = factory_db(&d);
    let log = exec_log("large").replace(r#""input_tokens":10"#, r#""input_tokens":300000"#);
    let path = dir.join("lint.log");
    fs::write(&path, log).unwrap();
    d.run("collect");
    let e = d.run("export --format json");
    assert_eq!(e[0]["cost_pico"], 750_066_000_000_i64);
    let bad = exec_log("overflow").replace(
        r#""input_tokens":10"#,
        r#""input_tokens":9223372036854775807"#,
    );
    fs::write(&path, bad).unwrap();
    assert_eq!(d.go("collect").status.code(), Some(2));
    assert_eq!(d.total(), 300005);
}

impl Fixture {
    fn apps(&self, args: &[&str]) -> V {
        let out = Command::new(BIN)
            .arg("--config")
            .arg(self.path("config.toml"))
            .args(["apps", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

#[test]
fn apps_exec_directory_lifecycle_and_conflicts() {
    let d = Fixture::new();
    let logs = d.path("My Logs");
    fs::create_dir(&logs).unwrap();
    let log = logs.join("job.log");
    fs::write(&log, exec_log("job")).unwrap();
    let dir = logs.to_str().unwrap();
    let probe = d.apps(&["detect", "--directory", dir]);
    assert_eq!(probe["format"], "codex-exec");
    assert_eq!(probe["action"], "register_exec_directory");
    assert!(probe["application"].is_null());
    let args = [
        "add",
        "--type",
        "codex-exec",
        "--name",
        "My Runner",
        "--directory",
        dir,
    ];
    let cfg = d.path("config.toml");
    d.change("log_level = \"info\"", "log_level = \"info\" # preserve me");
    assert_eq!(d.apps(&args)["action"], "added");
    let bytes = fs::read(&cfg).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("# preserve me"));
    assert_eq!(d.apps(&args)["action"], "unchanged");
    assert_eq!(fs::read(&cfg).unwrap(), bytes);
    assert_eq!(
        d.apps(&["get", "my runner"])["sources"][0]["directory"],
        logs.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(
        d.apps(&["detect", "--directory", dir])["action"],
        "configured"
    );
    let child = logs.join("child");
    fs::create_dir(&child).unwrap();
    let out = Command::new(BIN)
        .arg("--config")
        .arg(&cfg)
        .args([
            "apps",
            "add",
            "--type",
            "codex-exec",
            "--name",
            "Other",
            "--directory",
        ])
        .arg(child)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read(&cfg).unwrap(), bytes);
    assert_eq!(d.run("collect")["imported"], 1);
    assert_eq!(d.apps(&["list"])[0]["total_tokens"], 15);
    assert_eq!(d.apps(&["remove", "MY RUNNER"])["mappings_changed"], 1);
    fs::write(&log, exec_log("job2")).unwrap();
    assert_eq!(d.run("collect")["processed"], 0);
    assert_eq!(d.apps(&["get", "My Runner"])["mappings"], 0);
    assert_eq!(d.total(), 15);
    assert!(log.exists());
}

#[test]
fn apps_alias_reclassifies_prior_usage_without_rereading() {
    let d = Fixture::new();
    d.append(&(meta().replace("codex-tui", "vendor.app") + &modern("resp", "t")));
    d.run("collect");
    let raw = d.apps(&["detect"]);
    assert_eq!(raw["directories"][0]["originators"][0]["mapping"], "raw");
    assert_eq!(
        d.apps(&[
            "add",
            "--type",
            "originator",
            "--originator",
            "vendor.app",
            "--name",
            "My Editor"
        ])["action"],
        "added"
    );
    assert_eq!(d.run("collect")["bytes"], 0);
    let get = d.apps(&["get", "my editor"]);
    assert_eq!(get["originators"], json!(["vendor.app"]));
    assert_eq!(get["events"], 1);
    assert_eq!(d.run("export --format json")[0]["originator"], "vendor.app");
    assert!(
        !d.go("apps add --name Other --type originator --originator vendor.app")
            .status
            .success()
    );
    d.apps(&["remove", "My Editor"]);
    d.run("collect");
    assert_eq!(
        d.run("stats --group-by app")[0]["application"],
        "vendor.app"
    );
    assert_eq!(d.total(), 15);
}

#[test]
fn apps_detect_and_get_are_read_only() {
    let d = Fixture::new();
    d.append(&(meta() + &modern("r", "t")));
    let dir = factory_dir(&d);
    fs::write(dir.join("lint.log"), exec_log("b")).unwrap();
    fs::write(dir.join("secrets.prompt.txt"), "PRIVATE").unwrap();
    let config = fs::read(d.path("config.toml")).unwrap();
    let detection = d.apps(&["detect"]);
    assert_eq!(
        detection["directories"][0]["originators"][0]["application"],
        "Codex CLI"
    );
    assert_eq!(detection["directories"][1]["exec_matches"], 1);
    assert!(!detection.to_string().contains("PRIVATE"));
    assert_eq!(
        d.apps(&["get", "AI Factory"])["sources"][0]["type"],
        "ai-factory"
    );
    assert_eq!(d.apps(&["list"])[0]["events"], 0);
    for f in ["collector.sqlite", "pricing.toml", "collector.lock"] {
        assert!(!d.path(f).exists())
    }
    assert_eq!(config, fs::read(d.path("config.toml")).unwrap());
    assert!(!d.go("apps get unavailable").status.success());
    assert!(!d.go("apps remove Kraiven").status.success());
    d.run("collect");
    let file = fs::File::open(d.path("collector.lock")).unwrap();
    file.lock().unwrap();
    assert_eq!(d.apps(&["get", "Codex CLI"])["events"], 1);
    assert!(
        !d.go("apps add --type originator --originator codex-tui --name Terminal")
            .status
            .success()
    );
    assert_eq!(config, fs::read(d.path("config.toml")).unwrap());
}

#[test]
fn apps_exclusive_home_preserves_turn_evidence_and_scoped_backfill() {
    let d = Fixture::new();
    let home = d.path("private");
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let data = meta()
        + &context("t")
        + &modern("r", "t")
        + &line(
            "turn_context",
            json!({"originator":"orca_desktop","turn_id":"t2"}),
        )
        + &modern("r2", "t2");
    fs::write(sessions.join("rollout-test.jsonl"), data).unwrap();
    d.apps(&[
        "add",
        "--name",
        "Custom",
        "--type",
        "codex-home",
        "--directory",
        home.to_str().unwrap(),
    ]);
    assert_eq!(
        d.run(&format!("backfill --source {}", d.0.path().display()))["files"],
        0
    );
    assert_eq!(d.run("sources")["sources"], 2);
    assert_eq!(d.run("collect")["imported"], 2);
    assert_eq!(d.run("stats --app Custom")[0]["total_tokens"], 15);
    assert_eq!(d.run("stats --app Orca")[0]["total_tokens"], 15);
    assert_eq!(
        d.run("export --format json")[0]["application_method"],
        "configured_home"
    );
    assert!(
        !d.go(&format!(
            "apps add --name Bad --type codex-home --directory {}",
            d.0.path().display()
        ))
        .status
        .success()
    );
    d.apps(&["remove", "Custom"]);
    d.run("collect");
    assert_eq!(d.total(), 30);
    assert_eq!(d.run("stats --app codex-tui")[0]["total_tokens"], 15);
}

#[test]
fn apps_probe_limits_work_and_checks_real_usage() {
    let d = Fixture::new();
    let dir = d.path("logs");
    fs::create_dir(&dir).unwrap();
    for x in 0..70 {
        fs::write(
            dir.join(format!("{x}.log")),
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":100}}\n",
        )
        .unwrap();
    }
    let probe = d.apps(&["detect", "--directory", dir.to_str().unwrap()]);
    assert_eq!(probe["format"], "unknown");
    assert_eq!(probe["sampled_files"], 64);
    assert_eq!(probe["limited"], true);
    assert!(
        !d.go("apps add --type originator --name App")
            .status
            .success()
    );
    assert!(
        !d.go("apps add --type codex-exec --name App --originator codex-tui")
            .status
            .success()
    );
}

#[test]
fn apps_shared_copy_revokes_exclusive_attribution() {
    let d = Fixture::new();
    let home = d.path("private");
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let original = sessions.join("rollout-a.jsonl");
    fs::write(&original, meta() + &modern("resp", "t")).unwrap();
    d.apps(&[
        "add",
        "--type",
        "codex-home",
        "--directory",
        home.to_str().unwrap(),
        "--name",
        "Custom",
    ]);
    d.run("collect");
    assert_eq!(d.run("stats --app Custom")[0]["events"], 1);
    fs::copy(&original, d.file()).unwrap();
    assert_eq!(d.run("collect")["imported"], 0);
    assert_eq!(d.run("stats --app codex-tui")[0]["total_tokens"], 15);
    assert_eq!(d.total(), 15);
}

#[test]
fn runtime_only_origins_share_unknown_and_keep_raw_identifiers() {
    let d = Fixture::new();
    d.append(&meta().replace("codex-tui", "codex_exec"));
    d.append(&modern("r0", "t0"));
    for (n, raw) in [
        "codex-app-server",
        "Codex SDK",
        "codex_mcp_server",
        "my_exec_client",
        "codex-tui",
    ]
    .iter()
    .enumerate()
    {
        let t = format!("other-{n}");
        d.append(&line("turn_context", json!({"originator":raw,"turn_id":t})));
        d.append(&modern(&format!("resp-{n}"), &t));
    }
    d.run("collect");
    let list = d.apps(&["list"]);
    assert_eq!(list.as_array().unwrap().len(), 3);
    let unknown = d.apps(&["get", "Unknown"]);
    assert_eq!(unknown["events"], 4);
    assert_eq!(unknown["total_tokens"], 60);
    assert_eq!(
        unknown["runtimes"],
        json!([
            "codex_app_server",
            "codex_exec",
            "codex_mcp_server",
            "codex_sdk"
        ])
    );
    assert_eq!(d.apps(&["get", "codex_exec"])["name"], "Unknown");
    assert_eq!(
        d.run("stats --app unknown --group-by runtime")
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let export = d.run("export --format json");
    assert_eq!(export[0]["originator"], "codex_exec");
    assert_eq!(export[1]["turn_originator"], "codex-app-server");
    assert_eq!(export[1]["application_confidence"], "unknown");
    assert_eq!(export[4]["application"], "my_exec_client");
    assert_eq!(export[5]["application"], "Codex CLI");
    let probe = d.apps(&["detect"]);
    assert_eq!(
        probe["directories"][0]["originators"][0]["application"],
        "Unknown"
    );
    d.apps(&[
        "add",
        "--type",
        "originator",
        "--originator",
        "codex_exec",
        "--name",
        "My Runner",
    ]);
    assert_eq!(d.run("collect")["bytes"], 0);
    assert_eq!(d.apps(&["get", "My Runner"])["total_tokens"], 15);
    assert_eq!(d.apps(&["get", "Unknown"])["total_tokens"], 45);
    assert_eq!(d.total(), 90);
}

#[test]
fn generic_turn_does_not_hide_matched_application_log() {
    let d = Fixture::new();
    fs::write(factory_dir(&d).join("lint.log"), exec_log("a")).unwrap();
    d.append(
        &(meta().replace("codex-tui", "codex_exec")
            + &line(
                "turn_context",
                json!({"originator":"codex_exec","turn_id":"t"}),
            )
            + &modern("resp", "t")),
    );
    d.run("collect");
    let apps = d.apps(&["list"]);
    assert_eq!(apps.as_array().unwrap().len(), 1);
    assert_eq!(apps[0]["name"], "AI Factory");
    assert_eq!(apps[0]["total_tokens"], 15);
    assert_eq!(d.run("export --format json")[0]["runtime"], "codex_exec");
}

#[test]
fn upgrade_v2_relabels_runtime_only_usage_and_queues_corrections_once() {
    let d = Fixture::new();
    let db = d.db();
    db.execute_batch(include_str!("../migrations/001.sql"))
        .unwrap();
    db.execute_batch(include_str!("../migrations/002.sql"))
        .unwrap();
    db.execute_batch("INSERT INTO devices(id) VALUES('local');
        INSERT INTO threads(id,originator) VALUES('a','codex_exec'),('b','codex-tui'),('c',NULL);
        INSERT INTO usage_events(id,event_key,thread_id,source_format,total_tokens) VALUES
        (1,'one','a','response',50),(2,'two','b','response',75),(3,'three','c','counter',25);
        INSERT INTO attribution(event_id,application,application_method) VALUES
        (1,'Codex Exec','origin_inferred'),(2,'Codex CLI','origin_inferred'),(3,NULL,'origin_inferred');
        UPDATE sync_outbox SET pending=0;").unwrap();
    assert_eq!(d.apps(&["get", "Unknown"])["total_tokens"], 75);
    assert_eq!(d.run("stats --app Unknown")[0]["total_tokens"], 75);
    assert_eq!(d.apps(&["get", "Unknown"])["events"], 2);
    assert_eq!(d.total(), 150);
    let revisions: Vec<i64> = db
        .prepare("SELECT revision FROM sync_outbox ORDER BY event_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(revisions, [2, 1, 2]);
}

#[test]
fn signed_out_commands_keep_the_local_queue_and_settings() {
    let d = Fixture::new();
    d.append(&(meta() + &modern("login-test", "turn")));
    d.run("collect");
    let before = d.run("sync --status");
    let config = fs::read(d.path("config.toml")).unwrap();
    let identity = d.run("whoami");
    assert_eq!(identity["authenticated"], false);
    assert_eq!(identity["device_id"], d.run("status")["device_id"]);
    assert_eq!(d.run("logout")["sync_enabled"], false);
    assert_eq!(d.run("logout")["sync_enabled"], false);
    assert!(
        !d.go("login --endpoint http://example.invalid")
            .status
            .success()
    );
    assert_eq!(d.run("sync --status"), before);
    assert_eq!(fs::read(d.path("config.toml")).unwrap(), config);
}

#[test]
fn sync_paces_batches_and_retries_the_same_batch_after_a_short_429() {
    use std::time::{Duration, Instant};
    let d = Fixture::new();
    d.append(&(meta() + &modern("r", "x") + &modern("s", "x") + &modern("t", "x")));
    d.run("collect");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    d.change("enabled = false", "enabled = true");
    d.change("keychain", "none");
    d.change("batch_size = 500", "batch_size = 1");
    d.change("endpoint = \"\"", &format!("endpoint = 'http://{addr}'"));
    let task = std::thread::spawn(move || {
        let mut batches = Vec::new();
        let mut times = Vec::new();
        for n in 0..4 {
            let (mut stream, _) = server.accept().unwrap();
            times.push(Instant::now());
            let mut reader = BufReader::new(&stream);
            let mut key = String::new();
            let mut len = 0;
            for line in reader.by_ref().lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(": ") {
                    match name.to_ascii_lowercase().as_str() {
                        "content-length" => len = value.parse().unwrap(),
                        "idempotency-key" => key = value.to_owned(),
                        _ => (),
                    }
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            assert!(!key.is_empty());
            assert_eq!(serde_json::from_slice::<V>(&body).unwrap()["batch_id"], key);
            batches.push((key, body));
            let (status, ack) = if n == 1 {
                ("429 Too Many Requests\r\nRetry-After: 1", "")
            } else {
                ("200 OK", r#"{"accepted_all":true}"#)
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ack}",
                ack.len()
            )
            .unwrap();
        }
        assert!(times[1] - times[0] >= Duration::from_millis(80));
        assert!(times[2] - times[1] >= Duration::from_millis(990));
        assert_ne!(batches[0], batches[1]);
        assert_eq!(batches[1], batches[2]);
        assert_ne!(batches[2], batches[3]);
    });
    assert_eq!(d.run("sync")["sent"], 3);
    task.join().unwrap();
    assert_eq!(d.run("sync --status")["pending_sync"], 0);
}
