//! A server with no tools, that says why: what an agent has in place of a tool that can't start.

use crate::Heard;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

type Out = Box<dyn Fn(Heard) -> bool + Send + Sync>;

pub struct Without {
    name: String,
    why: String,
    heard: Out,
}

impl Without {
    pub(crate) fn new(name: &str, why: &str, heard: Out) -> Self {
        let (name, why) = (name.to_owned(), why.to_owned());
        Self { name, why, heard }
    }

    pub fn say(&self, line: &[u8]) {
        if let Some(answer) = answer(line, &self.name, &self.why) {
            (self.heard)(Heard::Line(answer));
        }
    }
}

/// What a message is, without taking all of it apart.
#[derive(Deserialize)]
pub(crate) struct Peek<'a> {
    /// (Not `null` either.)
    #[serde(borrow, default)]
    pub id: Option<&'a RawValue>,
    #[serde(borrow, default)]
    pub method: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    pub result: Option<&'a RawValue>,
    #[serde(borrow, default)]
    pub error: Option<&'a RawValue>,
}

impl<'a> Peek<'a> {
    /// `None`: this isn't one message.
    pub fn at(line: &'a [u8]) -> Option<Self> {
        // (A list of these four, in their order, would be read as one too.)
        let first = line.iter().find(|byte| !byte.is_ascii_whitespace());
        if first != Some(&b'{') {
            return None;
        }
        serde_json::from_slice(line).ok()
    }

    pub fn id(&self) -> Option<Value> {
        self.id.and_then(|id| serde_json::from_str(id.get()).ok())
    }

    /// Whether this answers the request with that id.
    pub fn answers(&self, asked: &Value) -> bool {
        self.method.is_none() && self.id().as_ref() == Some(asked)
    }
}

pub(crate) fn line(message: &Value) -> Vec<u8> {
    message.to_string().into_bytes()
}

pub(crate) fn error(id: &Value, why: &str) -> Vec<u8> {
    line(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": why } }))
}

/// `None`: nothing is waiting for an answer to `said`.
pub(crate) fn answer(said: &[u8], name: &str, why: &str) -> Option<Vec<u8>> {
    let Some(peek) = Peek::at(said) else {
        let parse = json!({ "code": -32700, "message": "Parse error." });
        return Some(line(
            &json!({ "jsonrpc": "2.0", "id": null, "error": parse }),
        ));
    };
    let (Some(method), Some(id)) = (&peek.method, peek.id()) else {
        return None;
    };
    let result = match method.as_ref() {
        "initialize" => {
            #[derive(Deserialize)]
            struct Hello {
                params: Option<Params>,
            }
            #[derive(Deserialize)]
            struct Params {
                #[serde(rename = "protocolVersion")]
                version: Option<String>,
            }
            let hello: Option<Hello> = serde_json::from_slice(said).ok();
            let version = hello.and_then(|hello| hello.params?.version);
            json!({
                "protocolVersion": version.unwrap_or_else(|| "2025-06-18".into()),
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": name, "version": "0" },
                "instructions": why,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": [] }),
        _ => return Some(error(&id, why)),
    };
    Some(line(
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    ))
}
