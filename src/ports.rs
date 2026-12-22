use crate::domain::Tokens;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
#[derive(Default)]
pub struct Event {
    pub key: String,
    pub thread: String,
    pub turn: Option<String>,
    pub root: Option<String>,
    pub response: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tier: Option<String>,
    pub plan: Option<String>,
    pub tokens: Tokens,
    pub time: String,
    pub account: Option<String>,
    pub app: Option<String>,
    pub exec_metadata: Option<Value>,
}
pub struct Source {
    pub path: std::path::PathBuf,
    pub archived: bool,
    pub exec: Option<ExecContext>,
}
#[derive(Clone, Default, serde::Serialize)]
pub struct ExecContext {
    pub application: String,
    pub workflow_id: Option<String>,
    pub workflow: Option<String>,
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub node: Option<String>,
    pub repair: bool,
    pub profile_id: Option<String>,
    pub profile_label: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub repository: Option<String>,
    pub node_started: Option<String>,
    pub run_started: Option<String>,
}
pub trait Provider {
    fn discover(&self) -> Result<Vec<Source>>;
    fn parse(&self, source: &Source, line: &[u8], state: &mut Value) -> Result<Record>;
}
pub enum Record {
    Meta(Value),
    Usage(Box<Event>),
    Skip,
    Foreign,
    Unknown,
}
pub struct Checkpoint {
    pub size: u64,
    pub modified: String,
    pub offset: u64,
    pub signature: String,
    pub state: Value,
    pub errors: u64,
    pub last_valid: u64,
}
pub trait Repository {
    fn checkpoint(&self, key: &str, path: &Path, archived: bool) -> Result<Option<Checkpoint>>;
    fn save(&self, key: &str, s: &Source, c: &Checkpoint) -> Result<()>;
    fn meta(&self, v: Value) -> Result<()>;
    fn usage(&self, e: &Event) -> Result<bool>;
}
pub trait Client {
    fn post(&self, batch: &Value) -> Result<Vec<String>>;
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    NotInstalled,
    Stopped,
    Running,
}

pub trait Scheduler {
    fn install(&self, config: &Path, seconds: u32) -> Result<()>;
    fn uninstall(&self) -> Result<()>;
    fn state(&self) -> Result<ScheduleState>;
    fn start(&self) -> Result<()>;
    fn stop(&self) -> Result<()>;
    fn restart(&self, interval: Option<u32>) -> Result<()>;
}
