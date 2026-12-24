use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_NAME: usize = 64;

/// Words of the other side as they are shown and logged.
pub fn clean(text: &str, most: usize) -> String {
    let kept: String = text.chars().filter(|c| !c.is_control()).take(most).collect();
    kept.trim().to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Message {
    Hello(Hello),
    State(State),
    Run {
        id: u64,
        op: String,
        params: Value,
        files: Vec<FileRef>,
    },
    Need {
        id: u64,
        sha256: Vec<String>,
    },
    File {
        sha256: String,
        size: u64,
    },
    Done {
        id: u64,
        result: Value,
        files: Vec<FileRef>,
    },
    Error {
        id: Option<u64>,
        code: String,
        message: String,
        reason: Option<String>,
    },
    Cancel {
        id: u64,
    },
    /// The host has the answer to a block handed over ahead; until then the receiver keeps it.
    Got {
        id: u64,
    },
    /// The host ends the connection itself and does not come back for anything.
    Bye,
    Ping,
    Pong,
}

/// `state` is empty in a host's hello.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub app: String,
    pub name: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub state: Option<State>,
    /// Of a host that comes back for its blocks after a break: the same as before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// How many blocks a receiver takes beside the one it works on.
    #[serde(default)]
    pub ahead: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub device: String,
    pub models: Vec<Model>,
    pub busy: bool,
    /// Whether it can give speech the sound of a trained voice; an older Mimvox does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converts: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    pub role: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
}
