//! Pure bidirectional OpenAI `POST /v1/responses` <-> Chat Completions translator.
//!
//! Zero I/O, zero network, zero system-clock calls.

use serde_json::{json, Map, Value};

use crate::error::CoreError;

/// Translates an OpenAI `POST /v1/responses` JSON payload into an internal
/// Chat Completions JSON body suitable for `LlmGateway::chat_completions`.
pub fn responses_request_to_chat_body(req: &Value) -> Result<Value, CoreError> {
    let obj = req
        .as_object()
        .ok_or_else(|| CoreError::InvalidIdentifier {
            reason: "responses request body must be a JSON object".to_string(),
        })?;

    let mut messages: Vec<Value> = Vec::new();
    if let Some(instr) = obj.get("instructions").and_then(Value::as_str) {
        let trimmed = instr.trim();
        if !trimmed.is_empty() {
            messages.push(json!({
                "role": "system",
                "content": trimmed,
            }));
        }
    }

    match obj.get("input") {
        Some(Value::String(s)) => {
            messages.push(json!({
                "role": "user",
                "content": s,
            }));
        }
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(item_str) = item.as_str() {
                    messages.push(json!({ "role": "user", "content": item_str }));
                    continue;
                }
                let Some(item_obj) = item.as_object() else {
                    continue;
                };
                let item_type = item_obj.get("type").and_then(Value::as_str).unwrap_or("");
                if item_type == "function_call" {
                    let call_id = item_obj
                        .get("call_id")
                        .or_else(|| item_obj.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("call_0");
                    let name = item_obj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let arguments = match item_obj.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => "{}".to_string(),
                    };
                    messages.push(json!({
                        "role": "assistant",
                        "content": Value::Null,
                        "tool_calls": [{
                            "id": call_id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": arguments,
                            }
                        }]
                    }));
                    continue;
                }
                if item_type == "function_call_output" {
                    let call_id = item_obj
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("call_0");
                    let output_str = match item_obj.get("output") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    };
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": output_str,
                    }));
                    continue;
                }
                if let Some(role) = item_obj.get("role").and_then(Value::as_str) {
                    let content_str = extract_responses_content(item_obj.get("content"));
                    messages.push(json!({
                        "role": role,
                        "content": content_str,
                    }));
                } else if let Some(text) = item_obj.get("text").and_then(Value::as_str) {
                    messages.push(json!({
                        "role": "user",
                        "content": text,
                    }));
                }
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => {
            messages.push(json!({
                "role": "user",
                "content": other.to_string(),
            }));
        }
    }

    if messages.is_empty() {
        return Err(CoreError::InvalidIdentifier {
            reason: "responses request requires non-empty 'input' or 'instructions'".to_string(),
        });
    }

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("auto");

    let mut out = Map::new();
    out.insert("model".to_string(), json!(model));
    out.insert("messages".to_string(), Value::Array(messages));

    if let Some(max_out) = obj.get("max_output_tokens").and_then(Value::as_u64) {
        out.insert("max_tokens".to_string(), json!(max_out));
    } else if let Some(max_tok) = obj.get("max_tokens").and_then(Value::as_u64) {
        out.insert("max_tokens".to_string(), json!(max_tok));
    }

    for key in [
        "temperature",
        "top_p",
        "seed",
        "stream",
        "routing_policy",
        "cache_policy",
        "step_key",
        "tool_choice",
        "chat_template_kwargs",
    ] {
        if let Some(val) = obj.get(key) {
            out.insert(key.to_string(), val.clone());
        }
    }

    if let Some(effort) = obj
        .get("reasoning")
        .and_then(Value::as_object)
        .and_then(|r| r.get("effort"))
    {
        out.insert("reasoning_effort".to_string(), effort.clone());
    } else if let Some(effort) = obj.get("reasoning_effort") {
        out.insert("reasoning_effort".to_string(), effort.clone());
    }

    if let Some(Value::Array(tools)) = obj.get("tools") {
        let normalized_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let Some(tobj) = t.as_object() else {
                    return t.clone();
                };
                if tobj.get("function").is_some() {
                    return t.clone();
                }
                if tobj.get("type").and_then(Value::as_str) == Some("function") {
                    let mut fn_obj = Map::new();
                    if let Some(name) = tobj.get("name") {
                        fn_obj.insert("name".to_string(), name.clone());
                    }
                    if let Some(desc) = tobj.get("description") {
                        fn_obj.insert("description".to_string(), desc.clone());
                    }
                    if let Some(params) = tobj.get("parameters") {
                        fn_obj.insert("parameters".to_string(), params.clone());
                    }
                    json!({
                        "type": "function",
                        "function": Value::Object(fn_obj),
                    })
                } else {
                    t.clone()
                }
            })
            .collect();
        if !normalized_tools.is_empty() {
            out.insert("tools".to_string(), Value::Array(normalized_tools));
        }
    }

    Ok(Value::Object(out))
}

fn extract_responses_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut joined = Vec::new();
            for p in parts {
                if let Some(s) = p.as_str() {
                    joined.push(s.to_string());
                } else if let Some(pobj) = p.as_object() {
                    if let Some(txt) = pobj.get("text").and_then(Value::as_str) {
                        joined.push(txt.to_string());
                    } else if let Some(txt) = pobj.get("input_text").and_then(Value::as_str) {
                        joined.push(txt.to_string());
                    }
                }
            }
            joined.join("\n")
        }
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Translates an OpenAI Chat Completions JSON response into an OpenAI `POST /v1/responses` response.
#[must_use]
pub fn chat_response_to_responses_body(
    chat_resp: &Value,
    response_id: &str,
    created_at_unix: i64,
) -> Value {
    let model = chat_resp
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let choice = chat_resp
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let finish_reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str);
    let status = if finish_reason == Some("length") {
        "incomplete"
    } else {
        "completed"
    };

    let msg = choice.and_then(|c| c.get("message"));
    let text = msg
        .and_then(|m| {
            m.get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| m.get("reasoning_content").and_then(Value::as_str))
        })
        .unwrap_or("")
        .to_string();

    let tool_calls = msg
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array);

    let mut output: Vec<Value> = Vec::new();
    if !text.is_empty() || tool_calls.is_none_or(Vec::is_empty) {
        output.push(json!({
            "id": format!("msg_{response_id}"),
            "type": "message",
            "status": status,
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": text,
                "annotations": [],
            }],
        }));
    }

    if let Some(tcs) = tool_calls {
        for (idx, tc) in tcs.iter().enumerate() {
            let call_id = tc.get("id").and_then(Value::as_str).unwrap_or("call_0");
            let fn_obj = tc.get("function");
            let name = fn_obj
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let arguments = fn_obj
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("{}");
            output.push(json!({
                "id": format!("fc_{idx}_{response_id}"),
                "type": "function_call",
                "status": "completed",
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
            }));
        }
    }

    let usage = chat_resp.get("usage");
    let input_tokens = usage
        .and_then(|u| u.get("prompt_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage
        .and_then(|u| u.get("completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = usage
        .and_then(|u| u.get("total_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(input_tokens + output_tokens);
    let cached_tokens = usage
        .and_then(|u| u.get("prompt_tokens_details"))
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    json!({
        "id": response_id,
        "object": "response",
        "created_at": created_at_unix,
        "status": status,
        "model": model,
        "output": output,
        "output_text": text,
        "usage": {
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "total_tokens": total_tokens,
            "input_tokens_details": {
                "cached_tokens": cached_tokens,
            },
        },
    })
}

/// Translates a Chat Completions SSE chunk JSON into zero or more `(event_name, json_data)`
/// frames conforming to the OpenAI Responses streaming SSE protocol.
pub fn chat_sse_chunk_to_responses_sse_frames(
    chunk: &Value,
    response_id: &str,
    seq: &mut u64,
) -> Vec<(String, Value)> {
    let mut frames = Vec::new();
    let model = chunk
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("unknown");

    if *seq == 0 {
        frames.push((
            "response.created".to_string(),
            json!({
                "type": "response.created",
                "sequence_number": *seq,
                "response": {
                    "id": response_id,
                    "object": "response",
                    "status": "in_progress",
                    "model": model,
                }
            }),
        ));
        *seq += 1;
    }

    let choice = chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());

    if let Some(delta_txt) = choice.and_then(|c| c.get("delta")).and_then(|d| {
        d.get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                d.get("reasoning_content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
    }) {
        frames.push((
            "response.output_text.delta".to_string(),
            json!({
                "type": "response.output_text.delta",
                "sequence_number": *seq,
                "item_id": format!("msg_{response_id}"),
                "output_index": 0,
                "content_index": 0,
                "delta": delta_txt,
            }),
        ));
        *seq += 1;
    }

    if let Some(finish_reason) = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
    {
        let status = if finish_reason == "length" {
            "incomplete"
        } else {
            "completed"
        };
        let usage = chunk.get("usage");
        let input_tokens = usage
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output_tokens = usage
            .and_then(|u| u.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        frames.push((
            "response.completed".to_string(),
            json!({
                "type": "response.completed",
                "sequence_number": *seq,
                "response": {
                    "id": response_id,
                    "object": "response",
                    "status": status,
                    "model": model,
                    "usage": {
                        "input_tokens": input_tokens,
                        "output_tokens": output_tokens,
                        "total_tokens": input_tokens + output_tokens,
                    }
                }
            }),
        ));
        *seq += 1;
    }

    frames
}
