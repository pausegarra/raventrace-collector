use super::*;
use crate::config::init;
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
};

#[derive(Default)]
struct Memory(RefCell<HashMap<String, String>>);

impl Credentials for Memory {
    fn get(&self, account: &str) -> Result<Option<String>> {
        Ok(self.0.borrow().get(account).cloned())
    }
    fn put(&self, account: &str, token: &str) -> Result<()> {
        self.0.borrow_mut().insert(account.into(), token.into());
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<()> {
        self.0.borrow_mut().remove(account);
        Ok(())
    }
}

fn token(letter: char) -> String {
    format!("rvt_live_{}", letter.to_string().repeat(43))
}

fn server(replies: Vec<(char, u16, String)>) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (letter, status, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(|line| line.unwrap());
            assert_eq!(
                lines.next().unwrap(),
                "GET /api/v1/collector/whoami HTTP/1.1"
            );
            let expected = format!("authorization: Bearer {}", token(letter));
            assert!(
                lines
                    .take_while(|line| !line.is_empty())
                    .any(|line| line == expected)
            );
            write!(stream, "HTTP/1.1 {status} Test\r\nConnection: close\r\nLocation: /wrong\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    endpoint(&format!("http://localhost:{port}")).unwrap()
}

#[test]
fn login_verifies_before_replacing_credentials_and_logout_works_offline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let template =
        include_str!("../../../config.toml").replace("endpoint = \"\"", "endpoint = \"\" # keep");
    fs::write(&path, template).unwrap();
    let device = Uuid::new_v4().to_string();
    let body = json!({"device_id":device}).to_string();
    let url = server(vec![
        ('a', 200, body.clone()),
        ('a', 200, body.clone()),
        ('b', 200, json!({"device_id":Uuid::nil()}).to_string()),
        ('c', 401, token('c')),
        ('d', 200, body),
        ('d', 401, String::new()),
    ]);
    let store = Memory::default();
    let cfg = init(&path).unwrap().sync;
    let result = login(&store, &path, &cfg, &device, &url, &token('a')).unwrap();
    let cfg = init(&path).unwrap().sync;
    assert!(cfg.enabled);
    assert_eq!(cfg.authentication, "device");
    assert_eq!(result, whoami(&store, &cfg, &device).unwrap());
    assert!(!result.to_string().contains("rvt_live_"));
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# keep"));
    assert!(!saved.contains("rvt_live_"));
    assert!(
        login(&store, &path, &cfg, &device, &url, &token('b'))
            .unwrap_err()
            .to_string()
            .contains("another device")
    );
    let error = login(&store, &path, &cfg, &device, &url, &token('c')).unwrap_err();
    assert!(!format!("{error:#}").contains("rvt_live_"));
    assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    assert_eq!(load(&store, &cfg, &url, &device).unwrap(), Some(token('a')));
    assert!(load(&store, &cfg, &url, "other").is_err());
    let other = endpoint("http://localhost:1").unwrap();
    assert!(load(&store, &cfg, &other, &device).is_err());
    assert!(
        login(&store, &path, &cfg, &device, &other, &token('d'))
            .unwrap_err()
            .to_string()
            .contains("logout")
    );
    login(&store, &path, &cfg, &device, &url, &token('d')).unwrap();
    assert!(
        whoami(&store, &cfg, &device)
            .unwrap_err()
            .to_string()
            .contains("revoked")
    );
    logout(&store, &path, &cfg, &device).unwrap();
    assert!(store.0.borrow().is_empty());
    assert!(!init(&path).unwrap().sync.enabled);
}

#[test]
fn failed_config_write_restores_prior_token() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = init(&dir.path().join("config.toml")).unwrap().sync;
    let device = Uuid::new_v4().to_string();
    let url = server(vec![('a', 200, json!({"device_id":device}).to_string())]);
    let store = Memory::default();
    let key = account(&url, &device);
    store.put(&key, "previous").unwrap();
    assert!(
        login(
            &store,
            &dir.path().join("missing"),
            &cfg,
            &device,
            &url,
            &token('a')
        )
        .is_err()
    );
    assert_eq!(store.get(&key).unwrap().as_deref(), Some("previous"));
}

#[test]
fn restrict_origins_and_refuse_redirects() {
    for s in [
        "http://localhost:8081",
        "http://127.0.0.1",
        "http://[::1]",
        "https://example.org",
    ] {
        assert!(endpoint(s).is_ok());
    }
    for s in [
        "http://example.org",
        "http://localhost.example.org",
        "https://u:p@example.org",
        "https://example.org/?token",
        "https://example.org/#token",
        "https://example.org/path",
        "file:///tmp",
    ] {
        assert!(endpoint(s).is_err());
    }
    let url = server(vec![('a', 302, String::new())]);
    assert!(
        verify(&url, &token('a'), &Uuid::nil().to_string(), 2)
            .unwrap_err()
            .to_string()
            .contains("302")
    );
}

#[test]
fn legacy_hostname_entry_is_only_read_over_https_and_survives_logout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = init(&path).unwrap().sync;
    cfg.enabled = true;
    cfg.endpoint = "https://example.org/legacy".into();
    let store = Memory::default();
    store.put("example.org", "legacy").unwrap();
    let origin = configured_endpoint(&cfg).unwrap();
    assert_eq!(origin.as_str(), "https://example.org/");
    assert_eq!(
        load(&store, &cfg, &origin, "id").unwrap().as_deref(),
        Some("legacy")
    );
    assert!(load(&store, &cfg, &endpoint("http://localhost").unwrap(), "id").is_err());
    logout(&store, &path, &cfg, "id").unwrap();
    assert_eq!(store.get("example.org").unwrap().as_deref(), Some("legacy"));
}
