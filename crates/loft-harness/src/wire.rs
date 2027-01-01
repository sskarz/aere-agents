// Added for Aere Agents.
//! Pure JSON, text, and canonical event helpers shared by the harness
//! protocol translators (`loft-harness-acp`, `loft-harness-codex`,
//! `loft-harness-claude`).

use crate::{HarnessEvent, ToolImage, ToolResult};
use loft_protocol::{
    DeltaChannel, ItemBody, ItemStatus, NoticeLevel, QuestionOption, SlashCommandInfo, ToolKind,
    TurnStatus, Usage,
};
use serde_json::{Value, json};
use std::borrow::Cow;

// -- JSON extraction --------------------------------------------------------

/// JSON-RPC id formatted as a stable string (echoed back in request replies).
pub fn id_string(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

pub fn str_or<'a>(v: &'a Value, key: &str) -> &'a str {
    str_at(v, key).unwrap_or_default()
}

pub fn str_ptr_at<'a>(v: &'a Value, ptr: &str) -> Option<&'a str> {
    v.pointer(ptr).and_then(Value::as_str)
}

pub fn str_ptr<'a>(v: &'a Value, ptr: &str) -> &'a str {
    str_ptr_at(v, ptr).unwrap_or_default()
}

pub fn bool_at(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn u64_at(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

pub fn u64_opt(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

pub fn u64_ptr(v: &Value, ptr: &str) -> u64 {
    v.pointer(ptr).and_then(Value::as_u64).unwrap_or(0)
}

pub fn list_of<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

pub fn list_ptr<'a>(v: &'a Value, ptr: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(ptr)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

pub fn is_empty_json(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

/// Parse one JSONL frame, logging malformed lines without failing the session.
pub fn parse_line(agent: &str, line: &str) -> Option<Value> {
    match serde_json::from_str(line) {
        Ok(v) => Some(v),
        Err(err) => {
            // Never log the raw line: it can hold anything the agent read.
            tracing::warn!(%agent, %err, len = line.len(), "unparseable agent line");
            None
        }
    }
}

pub fn jsonrpc_request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn jsonrpc_notify(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub fn jsonrpc_reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

// -- Text and display normalization -----------------------------------------

/// Collapse line breaks and excess whitespace into a single-line title.
pub fn one_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
            continue;
        }
        if count + usize::from(space) >= max_chars {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Strip `cwd/` prefix from `path` for compact display.
pub fn relative_path(path: &str, cwd: &str) -> String {
    let prefix = format!("{}/", cwd.trim_end_matches('/'));
    path.strip_prefix(&prefix).unwrap_or(path).to_owned()
}

pub fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Truncate `s` on a UTF-8 char boundary to at most `max` bytes, adding `…`.
pub fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Quote a command word when it contains shell metacharacters or spaces.
fn as_shell_word(word: &str) -> Cow<'_, str> {
    let is_plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,~".contains(c);
    if !word.is_empty() && word.chars().all(is_plain) {
        return Cow::Borrowed(word);
    }
    Cow::Owned(format!("'{}'", word.replace('\'', r"'\''")))
}

/// The command string a tool input carries, under the names agents use.
pub fn command_of(input: &Value) -> Option<String> {
    let text = |key: &str| {
        let value = input.get(key)?;
        let words = || {
            let parts = value
                .as_array()?
                .iter()
                .map(|w| Some(as_shell_word(w.as_str()?)))
                .collect::<Option<Vec<_>>>()?;
            Some(parts.join(" "))
        };
        let text = value.as_str().map(str::to_owned).or_else(words)?;
        (!text.is_empty()).then_some(text)
    };
    ["command", "cmd", "CommandLine", "command_line"]
        .into_iter()
        .find_map(text)
}

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// "152K", "6.7K", "1.2M".
pub fn short_tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}K", n / 1_000),
        n if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        n => n.to_string(),
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "CLI harness adapters never compile for wasm"
)]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

// -- Canonical event and item constructors ----------------------------------

pub fn tool_call(
    tool: impl Into<String>,
    tool_kind: ToolKind,
    title: impl Into<String>,
    input: Value,
) -> ItemBody {
    ItemBody::ToolCall {
        tool: tool.into(),
        tool_kind,
        title: title.into(),
        input,
        output: None,
        is_error: false,
        images: Vec::new(),
    }
}

pub fn tool_result(
    output: impl Into<String>,
    is_error: bool,
    images: Vec<ToolImage>,
) -> ToolResult {
    ToolResult {
        output: output.into(),
        is_error,
        images,
    }
}

pub fn notice(level: NoticeLevel, text: impl Into<String>) -> HarnessEvent {
    HarnessEvent::Notice {
        level,
        text: text.into(),
    }
}

pub fn warn_notice(text: impl Into<String>) -> HarnessEvent {
    notice(NoticeLevel::Warning, text)
}

pub fn not_sent(text: &str) -> HarnessEvent {
    warn_notice(format!("Not sent: {text}"))
}

pub fn item_completed(
    native_id: impl Into<String>,
    body: Option<ItemBody>,
    tool_result: Option<ToolResult>,
    status: ItemStatus,
) -> HarnessEvent {
    HarnessEvent::ItemCompleted {
        native_id: native_id.into(),
        body,
        tool_result,
        status,
    }
}

pub fn item_delta(
    native_id: impl Into<String>,
    channel: DeltaChannel,
    text: impl Into<String>,
) -> HarnessEvent {
    HarnessEvent::ItemDelta {
        native_id: native_id.into(),
        channel,
        text: text.into(),
    }
}

pub fn turn_completed(
    status: TurnStatus,
    usage: Option<Usage>,
    error: Option<String>,
) -> HarnessEvent {
    HarnessEvent::TurnCompleted {
        status,
        usage,
        error,
    }
}

pub fn turn_failed(error: impl Into<String>) -> HarnessEvent {
    turn_completed(TurnStatus::Failed, None, Some(error.into()))
}

pub fn needs_mode(why: impl Into<String>) -> [HarnessEvent; 2] {
    [HarnessEvent::NeedsMode, turn_failed(why)]
}

pub fn question_option(label: impl Into<String>, description: impl Into<String>) -> QuestionOption {
    QuestionOption {
        label: label.into(),
        description: description.into(),
    }
}

pub fn slash_command(
    name: impl Into<String>,
    description: impl Into<String>,
    argument_hint: impl Into<String>,
    builtin: bool,
) -> SlashCommandInfo {
    SlashCommandInfo {
        name: name.into(),
        description: description.into(),
        argument_hint: argument_hint.into(),
        builtin,
        insert: String::new(),
    }
}
