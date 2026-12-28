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
    openai_to_anthropic_request_with_stream(
        body,
        upstream_model,
        anthropic_version,
        force_strip_sampling,
        false,
    )
}

#[must_use]
pub fn openai_to_anthropic_request_with_stream(
    body: &Value,
    upstream_model: &str,
    anthropic_version: &str,
    force_strip_sampling: bool,
    stream: bool,
) -> Value {
    let mut out = Map::new();
    out.insert(
        "model".to_string(),
        Value::String(upstream_model.to_string()),
    );
    out.insert("stream".to_string(), Value::Bool(stream));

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

/// Converts an inbound Anthropic `/v1/messages` request JSON body into an OpenAI-compatible
/// `/v1/chat/completions` JSON body so it can reuse ORBIT's unified syscall pipeline.
#[must_use]
pub fn anthropic_to_openai_request(body: &Value) -> Value {
    let mut out = Map::new();
    if let Some(model) = body.get("model") {
        out.insert("model".to_string(), model.clone());
    }
    if let Some(max_tokens) = body.get("max_tokens") {
        out.insert("max_tokens".to_string(), max_tokens.clone());
    }
    if let Some(stream) = body.get("stream") {
        out.insert("stream".to_string(), stream.clone());
    }
    if let Some(temp) = body.get("temperature").filter(|v| !v.is_null()) {
        out.insert("temperature".to_string(), temp.clone());
    }
    if let Some(top_p) = body.get("top_p").filter(|v| !v.is_null()) {
        out.insert("top_p".to_string(), top_p.clone());
    }
    if let Some(stop) = body.get("stop_sequences") {
        out.insert("stop".to_string(), stop.clone());
    }
    if let Some(step_key) = body.get("step_key") {
        out.insert("step_key".to_string(), step_key.clone());
    }

    let mut messages: Vec<Value> = Vec::new();
    if let Some(sys) = body.get("system") {
        if let Some(sys_text) = extract_text_content(Some(sys)) {
            if !sys_text.is_empty() {
                messages.push(json!({ "role": "system", "content": sys_text }));
            }
        }
    }

    if let Some(arr) = body.get("messages").and_then(Value::as_array) {
        for msg in arr {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            match msg.get("content") {
                Some(Value::String(s)) => {
                    messages.push(json!({ "role": role, "content": s }));
                }
                Some(Value::Array(blocks)) if role == "assistant" => {
                    let mut text_parts: Vec<String> = Vec::new();
                    let mut tool_calls: Vec<Value> = Vec::new();
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(t) = b.get("text").and_then(Value::as_str) {
                                    text_parts.push(t.to_string());
                                }
                            }
                            Some("tool_use") => {
                                let id = b.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                                let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                                let args =
                                    serde_json::to_string(b.get("input").unwrap_or(&json!({})))
                                        .unwrap_or_else(|_| "{}".to_string());
                                tool_calls.push(json!({
                                    "id": id,
                                    "type": "function",
                                    "function": { "name": name, "arguments": args },
                                }));
                            }
                            _ => {}
                        }
                    }
                    let mut m = Map::new();
                    m.insert("role".to_string(), Value::String("assistant".to_string()));
                    if text_parts.is_empty() && !tool_calls.is_empty() {
                        m.insert("content".to_string(), Value::Null);
                    } else {
                        m.insert("content".to_string(), Value::String(text_parts.join("\n")));
                    }
                    if !tool_calls.is_empty() {
                        m.insert("tool_calls".to_string(), Value::Array(tool_calls));
                    }
                    messages.push(Value::Object(m));
                }
                Some(Value::Array(blocks)) => {
                    let mut text_parts: Vec<String> = Vec::new();
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str) {
                            Some("tool_result") => {
                                let tc_id = b
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool_call");
                                let content_str = match b.get("content") {
                                    Some(Value::String(s)) => s.clone(),
                                    Some(other) => extract_text_content(Some(other))
                                        .unwrap_or_else(|| {
                                            serde_json::to_string(other).unwrap_or_default()
                                        }),
                                    None => String::new(),
                                };
                                messages.push(json!({
                                    "role": "tool",
                                    "tool_call_id": tc_id,
                                    "content": content_str,
                                }));
                            }
                            Some("text") => {
                                if let Some(t) = b.get("text").and_then(Value::as_str) {
                                    text_parts.push(t.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    if !text_parts.is_empty() {
                        messages.push(json!({
                            "role": role,
                            "content": text_parts.join("\n"),
                        }));
                    }
                }
                _ => {
                    messages.push(json!({ "role": role, "content": "" }));
                }
            }
        }
    }
    out.insert("messages".to_string(), Value::Array(messages));

    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let translated: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let name = t.get("name")?.as_str()?;
                let mut func = Map::new();
                func.insert("name".to_string(), Value::String(name.to_string()));
                if let Some(desc) = t.get("description") {
                    func.insert("description".to_string(), desc.clone());
                }
                func.insert(
                    "parameters".to_string(),
                    t.get("input_schema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                );
                Some(json!({
                    "type": "function",
                    "function": Value::Object(func),
                }))
            })
            .collect();
        if !translated.is_empty() {
            out.insert("tools".to_string(), Value::Array(translated));
        }
    }

    Value::Object(out)
}

/// Converts an OpenAI `/v1/chat/completions` JSON response into an Anthropic
/// `/v1/messages` JSON response.
#[must_use]
pub fn openai_to_anthropic_response(openai_json: &Value, requested_model: &str) -> Value {
    let raw_id = openai_json
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("msg_orbit");
    let id = if raw_id.starts_with("msg_") {
        raw_id.to_string()
    } else {
        format!("msg_{}", raw_id.trim_start_matches("chatcmpl-"))
    };
    let model = openai_json
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(requested_model);

    let choice = openai_json.pointer("/choices/0");
    let message = choice.and_then(|c| c.get("message"));
    let mut content: Vec<Value> = Vec::new();

    if let Some(text) = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
    {
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    if let Some(tool_calls) = message
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
    {
        for tc in tool_calls {
            let tc_id = tc.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
            let func = tc.get("function").unwrap_or(tc);
            let name = func.get("name").and_then(Value::as_str).unwrap_or("tool");
            let input = match func.get("arguments") {
                Some(Value::String(s)) => {
                    serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                }
                Some(v @ Value::Object(_)) => v.clone(),
                _ => json!({}),
            };
            content.push(json!({
                "type": "tool_use",
                "id": tc_id,
                "name": name,
                "input": input,
            }));
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }

    let stop_reason = match choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
    {
        Some("length") => "max_tokens",
        Some("tool_calls") => "tool_use",
        _ => "end_turn",
    };

    let input_tokens = openai_json
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = openai_json
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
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

/// Incrementally translates Anthropic `/v1/messages` SSE frames into OpenAI
/// `chat.completion.chunk` SSE frames (`Bytes`) + `data: [DONE]\n\n`.
#[derive(Debug, Default)]
pub struct AnthropicSseTranslator {
    buf: Vec<u8>,
    id: String,
    model: String,
    input_tokens: u64,
    output_tokens: u64,
    tool_indices: std::collections::BTreeMap<usize, usize>,
    next_tool_idx: usize,
    emitted_done: bool,
}

impl AnthropicSseTranslator {
    #[must_use]
    pub fn new(requested_model: &str) -> Self {
        Self {
            id: "chatcmpl-anthropic".to_string(),
            model: requested_model.to_string(),
            ..Default::default()
        }
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return out;
        }
        self.buf.extend_from_slice(chunk);
        while let Some((end_idx, sep_len)) = crate::streaming::find_sse_frame_boundary(&self.buf) {
            let frame_bytes = self.buf[..end_idx].to_vec();
            self.buf.drain(..end_idx + sep_len);
            let frame_str = String::from_utf8_lossy(&frame_bytes);
            self.translate_frame(&frame_str, &mut out);
        }
        out
    }

    pub fn finish(&mut self) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let rem = String::from_utf8_lossy(&self.buf).to_string();
            self.buf.clear();
            self.translate_frame(&rem, &mut out);
        }
        if !self.emitted_done {
            self.emitted_done = true;
            out.push(bytes::Bytes::from_static(b"data: [DONE]\n\n"));
        }
        out
    }

    fn emit_chunk(
        &self,
        delta: Value,
        finish_reason: Option<&str>,
        usage: Option<Value>,
    ) -> bytes::Bytes {
        let mut chunk = Map::new();
        chunk.insert("id".to_string(), Value::String(self.id.clone()));
        chunk.insert(
            "object".to_string(),
            Value::String("chat.completion.chunk".to_string()),
        );
        chunk.insert("created".to_string(), Value::Number(0.into()));
        chunk.insert("model".to_string(), Value::String(self.model.clone()));
        chunk.insert(
            "choices".to_string(),
            json!([{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
            }]),
        );
        if let Some(u) = usage {
            chunk.insert("usage".to_string(), u);
        }
        bytes::Bytes::from(format!("data: {}\n\n", Value::Object(chunk)))
    }

    fn translate_frame(&mut self, frame: &str, out: &mut Vec<bytes::Bytes>) {
        let mut event_name = String::new();
        let mut data_lines: Vec<&str> = Vec::new();
        for raw_line in frame.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(ev) = line.strip_prefix("event:") {
                event_name = ev.trim().to_string();
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        if data_lines.is_empty() {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(&data_lines.join("\n")) else {
            return;
        };
        let ev_type = if event_name.is_empty() {
            val.get("type").and_then(Value::as_str).unwrap_or("")
        } else {
            event_name.as_str()
        };

        match ev_type {
            "message_start" => {
                if let Some(msg) = val.get("message") {
                    if let Some(id) = msg.get("id").and_then(Value::as_str) {
                        self.id = id.to_string();
                    }
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        self.model = m.to_string();
                    }
                    if let Some(inp) = msg.pointer("/usage/input_tokens").and_then(Value::as_u64) {
                        self.input_tokens = inp;
                    }
                }
                out.push(self.emit_chunk(json!({ "role": "assistant" }), None, None));
            }
            "content_block_start" => {
                let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(cb) = val.get("content_block") {
                    if cb.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let tc_idx = self.next_tool_idx;
                        self.next_tool_idx += 1;
                        self.tool_indices.insert(block_idx, tc_idx);
                        let id = cb.get("id").and_then(Value::as_str).unwrap_or("call_0");
                        let name = cb.get("name").and_then(Value::as_str).unwrap_or("");
                        out.push(self.emit_chunk(
                            json!({
                                "tool_calls": [{
                                    "index": tc_idx,
                                    "id": id,
                                    "type": "function",
                                    "function": {
                                        "name": name,
                                        "arguments": ""
                                    }
                                }]
                            }),
                            None,
                            None,
                        ));
                    }
                }
            }
            "content_block_delta" => {
                let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                out.push(self.emit_chunk(json!({ "content": text }), None, None));
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                                out.push(self.emit_chunk(
                                    json!({ "reasoning_content": thinking }),
                                    None,
                                    None,
                                ));
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            {
                                let tc_idx =
                                    self.tool_indices.get(&block_idx).copied().unwrap_or(0);
                                out.push(self.emit_chunk(
                                    json!({
                                        "tool_calls": [{
                                            "index": tc_idx,
                                            "function": { "arguments": partial }
                                        }]
                                    }),
                                    None,
                                    None,
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(out_tok) = val.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                    self.output_tokens = out_tok;
                }
                let stop_reason = val
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .map(|sr| match sr {
                        "max_tokens" => "length",
                        "tool_use" => "tool_calls",
                        _ => "stop",
                    })
                    .unwrap_or("stop");
                let usage = json!({
                    "prompt_tokens": self.input_tokens,
                    "completion_tokens": self.output_tokens,
                    "total_tokens": self.input_tokens + self.output_tokens,
                });
                out.push(self.emit_chunk(json!({}), Some(stop_reason), Some(usage)));
            }
            "message_stop" if !self.emitted_done => {
                self.emitted_done = true;
                out.push(bytes::Bytes::from_static(b"data: [DONE]\n\n"));
            }
            _ => {}
        }
    }
}
