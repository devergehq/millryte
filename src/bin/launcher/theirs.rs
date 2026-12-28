//! What a session gets of what the tools on another Mac say. **Made anew from what is named here, and everything else is left out**: the
//! other Mac can answer, and asks this one for nothing. The protocol has more every year, such as a form for the user, an address to open or a
//! hint that a call needs no question. What our four tools say is all here.

use super::far::shown;
use serde_json::{json, Map, Value};

/// The numbers of errors that JSON-RPC itself has. They only say what went wrong. Any other one becomes the last of them, an error of the server.
const CODES: [i64; 5] = [-32700, -32600, -32601, -32602, -32603];

const LEFT_OUT: &str =
    "[Millryte on this Mac does not know this part of the answer, and left it out. Update Millryte on this Mac.]";

/// The whole answer to a call. `None` if nobody here can read it: the call may have been done all the same.
pub fn answer(id: &Value, theirs: &Value) -> Option<Value> {
    let has = |what| theirs.get(what).filter(|v| !v.is_null());
    let (what, value) = match (has("result"), has("error")) {
        (Some(r), None) => ("result", result(r)?),
        (None, Some(e)) => ("error", error(e)?),
        _ => return None,
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, what: value }))
}

fn result(theirs: &Value) -> Option<Value> {
    // From version 2026-07-28 of the protocol on, a result says whether it is one.
    if theirs.get("resultType").is_some_and(|t| t != "complete") {
        return None;
    }
    let part = |p: &Value| match p["text"].as_str().filter(|_| p["type"] == "text") {
        Some(text) => json!({ "type": "text", "text": text }),
        // Said, or the agent takes what is left for all of it.
        None => json!({ "type": "text", "text": LEFT_OUT }),
    };
    let parts = theirs["content"].as_array()?.iter().map(part);
    let mut ours = json!({ "content": parts.collect::<Vec<_>>() });
    if let Some(v) = theirs.get("structuredContent").filter(|v| v.is_object()) {
        ours["structuredContent"] = v.clone();
    }
    match theirs.get("isError") {
        None => {}
        Some(Value::Bool(b)) => ours["isError"] = json!(b),
        Some(_) => return None,
    }
    Some(ours)
}

fn error(theirs: &Value) -> Option<Value> {
    let code = theirs["code"].as_i64().filter(|c| CODES.contains(c));
    let message = shown(theirs["message"].as_str()?);
    Some(json!({ "code": code.unwrap_or(CODES[4]), "message": message }))
}

/// The answer to `initialize`, without the version of the protocol.
pub fn hello(theirs: &Value) -> Option<Value> {
    let mut ours = json!({
        // This process says itself when the list has changed.
        "capabilities": { "tools": { "listChanged": true } },
        "serverInfo": texts(&theirs["serverInfo"], &["name", "version"]),
    });
    if let Some(text) = theirs["instructions"].as_str() {
        ours["instructions"] = json!(text);
    }
    ours["serverInfo"]["name"].is_string().then_some(ours)
}

/// The answer to `tools/list`. `None` if one of the tools is none.
pub fn tools(theirs: &Value) -> Option<Value> {
    let tool = |t: &Value| {
        let mut ours = texts(t, &["name", "description"]);
        ours["inputSchema"] = t.get("inputSchema").filter(|s| s.is_object())?.clone();
        ours["name"].is_string().then_some(ours)
    };
    let all: Option<Vec<_>> = theirs.as_array()?.iter().map(tool).collect();
    Some(json!({ "tools": all? }))
}

fn texts(theirs: &Value, names: &[&str]) -> Value {
    let named = names
        .iter()
        .filter_map(|n| Some((n.to_string(), json!(theirs[n].as_str()?))));
    Value::Object(named.collect::<Map<_, _>>())
}
