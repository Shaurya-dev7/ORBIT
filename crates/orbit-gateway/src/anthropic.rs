//! Native Anthropic Messages API (`/v1/messages`) request/response translator.
//!
//! Converts ORBIT's standard OpenAI-compatible `/v1/chat/completions` JSON
//! seamlessly into Anthropic's `/v1/messages` format and back so budgets,
//! tool calling, metrics, and `$0` checkpoint replay work identically for Claude.

use serde_json::{json, Map, Value};

/// Default Anthropic `max_tokens` when omitted in OpenAI-style requests (Anthropic requires it).
pub const DEFAULT_ANTHROPIC_MAX_TOKENS: u64 = 4096;

/// Converts an OpenAI-format `/v1/chat/completions` JSON body into an Anthropic `/v1/messages` body.
///
/// - Extracts `system` / `developer` messages into Anthropic's top-level `"system"` field.
/// - Translates `user`, `assistant` (including `tool_calls`), and `tool` (`tool_result`) messages.
/// - Translates OpenAI `tools` (`function`) into Anthropic `tools` (`input_schema`).
/// - Forces `"stream": false` and ensures `"max_tokens"` is present.
/// - Automatically strips `temperature`, `top_p`, and `top_k` when `anthropic_version >= "2026-10-21"`
///   or `force_strip_sampling` is `true`.
#[must_use]
pub fn openai_to_anthropic_request(
    body: &Value,
    upstream_model: &str,
    anthropic_version: &str,
    force_strip_sampling: bool,
) -> Value {
    let mut out = Map::new();
    out.insert(
        "model".to_string(),
        Value::String(upstream_model.to_string()),
    );
    out.insert("stream".to_string(), Value::Bool(false));

    let max_tokens = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS);
    out.insert("max_tokens".to_string(), Value::Number(max_tokens.into()));

    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();

    if let Some(arr) = body.get("messages").and_then(Value::as_array) {
        for msg in arr {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            match role {
                "system" | "developer" => {
                    if let Some(text) = extract_text_content(msg.get("content")) {
                        if !text.is_empty() {
                            system_parts.push(text);
                        }
                    }
                }
                "tool" => {
                    let tool_use_id = msg
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("tool_call");
                    let content_text = extract_text_content(msg.get("content")).unwrap_or_default();
                    let block = json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": content_text,
                    });
                    // Coalesce consecutive tool results into the previous user message if possible
                    if let Some(last) = messages.last_mut() {
                        if last.get("role").and_then(Value::as_str) == Some("user") {
                            if let Some(Value::Array(blocks)) = last.get_mut("content") {
                                blocks.push(block);
                                continue;
                            }
                        }
                    }
                    messages.push(json!({
                        "role": "user",
                        "content": [block],
                    }));
                }
                "assistant" => {
                    let mut blocks: Vec<Value> = Vec::new();
                    if let Some(text) = extract_text_content(msg.get("content")) {
                        if !text.is_empty() {
                            blocks.push(json!({ "type": "text", "text": text }));
                        }
                    }
                    if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
                        for tc in tool_calls {
                            let id = tc.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                            let func = tc.get("function").unwrap_or(tc);
                            let name = func
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown");
                            let args_val = match func.get("arguments") {
                                Some(Value::String(s)) => {
                                    serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                                }
                                Some(v @ Value::Object(_)) => v.clone(),
                                _ => json!({}),
                            };
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": args_val,
                            }));
                        }
                    }
                    if blocks.is_empty() {
                        blocks.push(json!({ "type": "text", "text": "" }));
                    }
                    messages.push(json!({
                        "role": "assistant",
                        "content": blocks,
                    }));
                }
                _ => {
                    let content = msg
                        .get("content")
                        .cloned()
                        .unwrap_or(Value::String(String::new()));
                    messages.push(json!({
                        "role": "user",
                        "content": content,
                    }));
                }
            }
        }
    }

    if !system_parts.is_empty() {
        out.insert(
            "system".to_string(),
            Value::String(system_parts.join("\n\n")),
        );
    }
    out.insert("messages".to_string(), Value::Array(messages));

    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let translated: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let func = t.get("function").unwrap_or(t);
                let name = func.get("name")?.as_str()?;
                let mut entry = Map::new();
                entry.insert("name".to_string(), Value::String(name.to_string()));
                if let Some(desc) = func.get("description") {
                    entry.insert("description".to_string(), desc.clone());
                }
                entry.insert(
                    "input_schema".to_string(),
                    func.get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                );
                Some(Value::Object(entry))
            })
            .collect();
        if !translated.is_empty() {
            out.insert("tools".to_string(), Value::Array(translated));
        }
    }

    let strip_sampling = force_strip_sampling || anthropic_version >= "2026-10-21";
    if !strip_sampling {
        if let Some(temp) = body.get("temperature").filter(|v| !v.is_null()) {
            out.insert("temperature".to_string(), temp.clone());
        }
        if let Some(top_p) = body.get("top_p").filter(|v| !v.is_null()) {
            out.insert("top_p".to_string(), top_p.clone());
        }
    }

    if let Some(stop) = body.get("stop") {
        let seqs = match stop {
            Value::String(s) => Some(Value::Array(vec![Value::String(s.clone())])),
            Value::Array(_) => Some(stop.clone()),
            _ => None,
        };
        if let Some(s) = seqs {
            out.insert("stop_sequences".to_string(), s);
        }
    }

    Value::Object(out)
}

/// Converts an Anthropic `/v1/messages` JSON response into an OpenAI-compatible
/// `/v1/chat/completions` JSON response.
#[must_use]
pub fn anthropic_to_openai_response(anthropic_json: &Value, requested_model: &str) -> Value {
    let id = anthropic_json
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("msg_orbit");
    let model = anthropic_json
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(requested_model);

    let mut text_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    if let Some(blocks) = anthropic_json.get("content").and_then(Value::as_array) {
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        text_parts.push(t.to_string());
                    }
                }
                Some("tool_use") => {
                    let tc_id = b.get("id").and_then(Value::as_str).unwrap_or("call_0");
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args_str = serde_json::to_string(b.get("input").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".to_string());
                    tool_calls.push(json!({
                        "id": tc_id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_str,
                        }
                    }));
                }
                _ => {}
            }
        }
    }

    let finish_reason = match anthropic_json.get("stop_reason").and_then(Value::as_str) {
        Some("max_tokens") => "length",
        Some("tool_use") => "tool_calls",
        _ => "stop",
    };

    let input_tokens = anthropic_json
        .pointer("/usage/input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = anthropic_json
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut message = Map::new();
    message.insert("role".to_string(), Value::String("assistant".to_string()));
    if text_parts.is_empty() && !tool_calls.is_empty() {
        message.insert("content".to_string(), Value::Null);
    } else {
        message.insert("content".to_string(), Value::String(text_parts.join("")));
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    json!({
        "id": id,
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": finish_reason,
        }],
        "usage": {
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens,
        }
    })
}

fn extract_text_content(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            Some(texts.join("\n"))
        }
        _ => None,
    }
}
