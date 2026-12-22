use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub fn hash(s: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(s))
}
pub fn utc(s: &str) -> Option<String> {
    Some(
        DateTime::parse_from_rfc3339(s)
            .ok()?
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Nanos, true),
    )
}
#[derive(Deserialize, Serialize, Default, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct Tokens {
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_output_tokens: i64,
    pub total_tokens: i64,
}
impl Tokens {
    pub fn valid(mut self) -> Option<Self> {
        let sum = self.input_tokens.checked_add(self.output_tokens)?;
        if self.input_tokens < 0
            || self.output_tokens < 0
            || self.cached_input_tokens < 0
            || self.reasoning_output_tokens < 0
        {
            return None;
        }
        if self.total_tokens <= 0 {
            self.total_tokens = sum
        }
        Some(self)
    }
    pub fn delta(self, prev: Option<Self>, last: Option<Self>) -> Option<Self> {
        let p = prev.unwrap_or_default();
        if self == p
            || self.total_tokens == p.total_tokens
                && self.input_tokens == p.input_tokens
                && self.output_tokens == p.output_tokens
        {
            return None;
        }
        if self.total_tokens <= p.total_tokens
            || self.input_tokens < p.input_tokens
            || self.output_tokens < p.output_tokens
        {
            return last.or(Some(self));
        }
        Some(Self {
            input_tokens: self.input_tokens - p.input_tokens,
            cached_input_tokens: (self.cached_input_tokens - p.cached_input_tokens).max(0),
            output_tokens: self.output_tokens - p.output_tokens,
            reasoning_output_tokens: (self.reasoning_output_tokens - p.reasoning_output_tokens)
                .max(0),
            total_tokens: self.total_tokens - p.total_tokens,
        })
    }
}
#[derive(Deserialize)]
pub struct Catalog {
    pub version: String,
    pub rules: Vec<Rule>,
}
#[derive(Deserialize)]
pub struct Rule {
    pub provider: String,
    pub model: String,
    pub service_tier: String,
    pub currency: String,
    pub effective_from: String,
    pub effective_until: Option<String>,
    #[serde(default)]
    pub context_threshold: i64,
    pub input_price_per_million: String,
    pub cached_input_price_per_million: String,
    pub output_price_per_million: String,
    pub source: String,
}
fn rate(s: &str) -> Option<i128> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    if b.len() > 6 || !s.bytes().all(|v| v.is_ascii_digit() || v == b'.') {
        return None;
    }
    format!("{a}{b:0<6}").parse().ok()
}
impl Catalog {
    pub fn cost(
        &self,
        t: Tokens,
        model: &str,
        tier: &str,
        date: &str,
        currency: &str,
        context: i64,
    ) -> Option<i64> {
        let r = self
            .rules
            .iter()
            .filter(|r| {
                r.provider == "codex"
                    && r.currency == currency
                    && r.model == model
                    && r.service_tier == tier
                    && r.effective_from.as_str() <= date
                    && r.effective_until.as_deref().is_none_or(|d| date < d)
                    && context > r.context_threshold
            })
            .max_by_key(|r| (r.context_threshold, &r.effective_from))?;
        let cached = t.cached_input_tokens.min(t.input_tokens);
        let mut sum = 0i128;
        for (n, s) in [
            (t.input_tokens - cached, &r.input_price_per_million),
            (cached, &r.cached_input_price_per_million),
            (t.output_tokens, &r.output_price_per_million),
        ] {
            sum = sum.checked_add(i128::from(n).checked_mul(rate(s)?)?)?
        }
        i64::try_from(sum).ok()
    }
}
pub const UNKNOWN_APP: &str = "Unknown";

/// Recognize execution mechanisms only by full identifiers. A vendor name
/// containing "exec" or "sdk" can still identify a real application.
pub fn codex_runtime(raw: &str) -> Option<&'static str> {
    let name = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    Some(match name.as_str() {
        "codex_exec" | "exec" => "codex_exec",
        "codex_app_server" | "app_server" => "codex_app_server",
        "codex_mcp" | "codex_mcp_server" | "mcp_server" | "mcp" => "codex_mcp_server",
        "codex_sdk"
        | "codex_sdk_ts"
        | "codex_sdk_py"
        | "codex_sdk_python"
        | "codex_sdk_typescript"
        | "sdk" => "codex_sdk",
        _ => return None,
    })
}

pub fn app(s: &str) -> &str {
    match s {
        "kraiven" => "Kraiven",
        "orca_desktop" => "Orca",
        "codex-tui" => "Codex CLI",
        "codex_vscode" => "VS Code",
        "JetBrains.IntelliJ IDEA" => "IntelliJ IDEA",
        _ if s.trim().is_empty()
            || s.eq_ignore_ascii_case("unknown")
            || codex_runtime(s).is_some() =>
        {
            UNKNOWN_APP
        }
        "codex_work_desktop" => "Codex Work",
        _ => s,
    }
}
pub fn repo(url: &str) -> Option<String> {
    let bare = url
        .split(['?', '#'])
        .next()?
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let x = bare
        .split_once("://")
        .map_or(bare, |(_, v)| v)
        .rsplit('@')
        .next()?;
    let (host, path) = if bare.contains("://") {
        x.split_once('/')?
    } else {
        x.split_once([':', '/'])?
    };
    if host.is_empty()
        || path.is_empty()
        || host == "file"
        || path.starts_with('/')
        || x.contains(char::is_whitespace)
    {
        return None;
    }
    Some(format!("{}/{path}", host.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_transports() {
        for url in [
            "git@github.com:org/repo.git",
            "https://user:pass@github.com/org/repo.git?x",
            "ssh://git@GitHub.com/org/repo.git",
        ] {
            assert_eq!(repo(url).as_deref(), Some("github.com/org/repo"))
        }
        assert_eq!(repo("/a/b"), None);
        assert_eq!(
            repo("git@host:team/sub/repo.git").as_deref(),
            Some("host/team/sub/repo")
        );
    }
    #[test]
    fn invalid_and_overflow() {
        assert_eq!(
            Tokens {
                input_tokens: i64::MAX,
                output_tokens: 1,
                ..Default::default()
            }
            .valid(),
            None
        );
        assert_eq!(
            Tokens {
                input_tokens: -1,
                ..Default::default()
            }
            .valid(),
            None
        );
        let x = Tokens {
            input_tokens: 3,
            output_tokens: 2,
            ..Default::default()
        }
        .valid()
        .unwrap();
        assert_eq!(x.total_tokens, 5);
        assert!(x.delta(Some(x), None).is_none());
    }
    #[test]
    fn thresholds_unknown_and_dates() {
        let cat: Catalog = toml::from_str(include_str!("../pricing.toml")).unwrap();
        let t = Tokens {
            input_tokens: 10,
            cached_input_tokens: 9,
            output_tokens: 1,
            ..Default::default()
        };
        let price = |date, level, n| cat.cost(t, "gpt-5.4", level, date, "USD", n);
        assert_eq!(price("2026-03-04", "standard", 1), None);
        assert_eq!(price("2026-05-01", "fast", 1), None);
        assert_eq!(price("2026-05-01", "standard", 272000), Some(19750000));
        assert_eq!(price("2026-05-01", "standard", 272001), Some(32000000));
    }
}
