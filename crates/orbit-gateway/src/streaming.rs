//! OpenAI SSE chunk parser, tee-to-checkpoint accumulator, and `$0` synthetic SSE emitter.

use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Default)]
struct AccumulatedToolCall {
    id: String,
    kind: String,
    name: String,
    arguments: String,
}

/// Incrementally parses OpenAI-compatible `text/event-stream` byte chunks into a complete
/// `chat.completion` JSON payload while allowing callers to forward raw chunks immediately.
#[derive(Debug, Default)]
pub struct SseTeeAccumulator {
    buf: Vec<u8>,
    id: Option<String>,
    model: Option<String>,
    created: Option<u64>,
    role: Option<String>,
    content: String,
    has_content: bool,
    reasoning_content: String,
    has_reasoning_content: bool,
    tool_calls: BTreeMap<usize, AccumulatedToolCall>,
    finish_reason: Option<String>,
    usage: Option<Value>,
    done: bool,
}

impl SseTeeAccumulator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_done(&self) -> bool {
        self.done
    }

    #[must_use]
    pub fn has_any_output(&self) -> bool {
        self.has_content || self.has_reasoning_content || !self.tool_calls.is_empty()
    }

    /// Feeds an incoming byte slice from the upstream SSE response body.
    pub fn push_chunk(&mut self, chunk: &[u8]) {
        let _ = self.push_chunk_checked(chunk);
    }

    /// Feeds an incoming byte slice, returning `Err` if the buffered frame exceeds `MAX_SSE_FRAME_BYTES`.
    pub fn push_chunk_checked(&mut self, chunk: &[u8]) -> Result<(), &'static str> {
        if chunk.is_empty() {
            return Ok(());
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_SSE_FRAME_BYTES {
            self.buf.clear();
            return Err("SSE frame exceeded 4 MiB safety cap");
        }
        let mut scan_offset = self.buf.len().saturating_sub(3);
        self.buf.extend_from_slice(chunk);
        while let Some((end_idx, sep_len)) = find_sse_frame_boundary_from(&self.buf, scan_offset) {
            let frame_bytes = self.buf[..end_idx].to_vec();
            self.buf.drain(..end_idx + sep_len);
            scan_offset = 0;
            let frame_str = String::from_utf8_lossy(&frame_bytes);
            self.ingest_frame(&frame_str);
        }
        Ok(())
    }

    fn ingest_frame(&mut self, frame: &str) {
        let mut data_lines: Vec<&str> = Vec::new();
        for raw_line in frame.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
            }
        }
        if data_lines.is_empty() {
            return;
        }
        let data = data_lines.join("\n");
        let trimmed = data.trim();
        if trimmed == "[DONE]" {
            self.done = true;
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };

        if self.id.is_none() {
            if let Some(id) = val.get("id").and_then(Value::as_str) {
                self.id = Some(id.to_string());
            }
        }
        if self.model.is_none() {
            if let Some(m) = val.get("model").and_then(Value::as_str) {
                self.model = Some(m.to_string());
            }
        }
        if self.created.is_none() {
            if let Some(c) = val.get("created").and_then(Value::as_u64) {
                self.created = Some(c);
            }
        }
        if let Some(u) = val.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(u.clone());
        }

        if let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish_reason = Some(fr.to_string());
            }
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                if let Some(role) = delta.get("role").and_then(Value::as_str) {
                    self.role = Some(role.to_string());
                }
                if let Some(c) = delta.get("content").and_then(Value::as_str) {
                    self.has_content = true;
                    self.content.push_str(c);
                }
                if let Some(rc) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .or_else(|| delta.get("thinking"))
                    .and_then(Value::as_str)
                {
                    self.has_reasoning_content = true;
                    self.reasoning_content.push_str(rc);
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let idx = tc
                            .get("index")
                            .and_then(Value::as_u64)
                            .and_then(|v| usize::try_from(v).ok())
                            .unwrap_or(pos);
                        let entry = self.tool_calls.entry(idx).or_default();
                        if let Some(id) = tc.get("id").and_then(Value::as_str) {
                            entry.id = id.to_string();
                        }
                        if let Some(kind) = tc.get("type").and_then(Value::as_str) {
                            entry.kind = kind.to_string();
                        }
                        if let Some(func) = tc.get("function").and_then(Value::as_object) {
                            if let Some(name) = func.get("name").and_then(Value::as_str) {
                                entry.name.push_str(name);
                            }
                            if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                                entry.arguments.push_str(args);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Flushes any trailing incomplete buffer and returns the assembled `chat.completion` JSON.
    #[must_use]
    pub fn finish(mut self, fallback_model: &str) -> Value {
        if !self.buf.is_empty() {
            let rem = String::from_utf8_lossy(&self.buf).to_string();
            self.buf.clear();
            self.ingest_frame(&rem);
        }

        let mut msg = Map::new();
        msg.insert(
            "role".to_string(),
            Value::String(self.role.unwrap_or_else(|| "assistant".to_string())),
        );
        msg.insert(
            "content".to_string(),
            if self.has_content {
                Value::String(self.content)
            } else {
                Value::Null
            },
        );
        if self.has_reasoning_content {
            msg.insert(
                "reasoning_content".to_string(),
                Value::String(self.reasoning_content),
            );
        }
        if !self.tool_calls.is_empty() {
            let tcs: Vec<Value> = self
                .tool_calls
                .into_values()
                .enumerate()
                .map(|(i, tc)| {
                    json!({
                        "id": if tc.id.is_empty() { format!("call_{i}") } else { tc.id },
                        "type": if tc.kind.is_empty() { "function".to_string() } else { tc.kind },
                        "function": {
                            "name": tc.name,
                            "arguments": tc.arguments,
                        }
                    })
                })
                .collect();
            msg.insert("tool_calls".to_string(), Value::Array(tcs));
        }

        let mut out = Map::new();
        out.insert(
            "id".to_string(),
            Value::String(self.id.unwrap_or_else(|| "chatcmpl-orbit".to_string())),
        );
        out.insert(
            "object".to_string(),
            Value::String("chat.completion".to_string()),
        );
        out.insert(
            "created".to_string(),
            Value::Number(self.created.unwrap_or(0).into()),
        );
        out.insert(
            "model".to_string(),
            Value::String(
                self.model
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| fallback_model.to_string()),
            ),
        );
        out.insert(
            "choices".to_string(),
            json!([{
                "index": 0,
                "message": Value::Object(msg),
                "finish_reason": self.finish_reason.unwrap_or_else(|| "stop".to_string()),
            }]),
        );
        if let Some(usage) = self.usage {
            out.insert("usage".to_string(), usage);
        }
        Value::Object(out)
    }
}

/// Converts a persisted `chat.completion` JSON response into standard OpenAI SSE frames
/// (`chat.completion.chunk` deltas + final usage/finish_reason + `data: [DONE]`).
#[must_use]
pub fn synthesize_openai_sse_frames(completion_json: &Value) -> Vec<Bytes> {
    let id = completion_json
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("chatcmpl-orbit-replay");
    let model = completion_json
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("orbit-replay");
    let created = completion_json
        .get("created")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let choice = completion_json
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let msg = choice.and_then(|c| c.get("message"));
    let role = msg
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("assistant");
    let finish_reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("stop");

    let mut frames = Vec::new();

    let mut delta = Map::new();
    delta.insert("role".to_string(), Value::String(role.to_string()));
    if let Some(content) = msg.and_then(|m| m.get("content")) {
        if !content.is_null() {
            delta.insert("content".to_string(), content.clone());
        }
    }
    if let Some(rc) = msg.and_then(|m| m.get("reasoning_content")) {
        if !rc.is_null() {
            delta.insert("reasoning_content".to_string(), rc.clone());
        }
    }
    if let Some(tcs) = msg
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
    {
        let indexed: Vec<Value> = tcs
            .iter()
            .enumerate()
            .map(|(idx, tc)| {
                let mut obj = tc.as_object().cloned().unwrap_or_default();
                obj.insert("index".to_string(), Value::Number((idx as u64).into()));
                Value::Object(obj)
            })
            .collect();
        if !indexed.is_empty() {
            delta.insert("tool_calls".to_string(), Value::Array(indexed));
        }
    }

    let chunk1 = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": Value::Object(delta),
            "finish_reason": Value::Null,
        }]
    });
    frames.push(Bytes::from(format!("data: {chunk1}\n\n")));

    let mut chunk2 = Map::new();
    chunk2.insert("id".to_string(), Value::String(id.to_string()));
    chunk2.insert(
        "object".to_string(),
        Value::String("chat.completion.chunk".to_string()),
    );
    chunk2.insert("created".to_string(), Value::Number(created.into()));
    chunk2.insert("model".to_string(), Value::String(model.to_string()));
    chunk2.insert(
        "choices".to_string(),
        json!([{
            "index": 0,
            "delta": {},
            "finish_reason": finish_reason,
        }]),
    );
    if let Some(usage) = completion_json.get("usage").filter(|u| !u.is_null()) {
        chunk2.insert("usage".to_string(), usage.clone());
    }
    frames.push(Bytes::from(format!("data: {}\n\n", Value::Object(chunk2))));
    frames.push(Bytes::from_static(b"data: [DONE]\n\n"));
    frames
}

/// Hard cap for a single buffered SSE frame to prevent unbounded RAM growth on malformed streams.
pub const MAX_SSE_FRAME_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn find_sse_frame_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    find_sse_frame_boundary_from(buf, 0)
}

pub(crate) fn find_sse_frame_boundary_from(buf: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start.min(buf.len());
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod sse_buffer_tests {
    use super::*;

    #[test]
    fn chunked_frame_reassembly_and_oversized_rejection() {
        let mut acc = SseTeeAccumulator::new();
        assert!(acc.push_chunk_checked(b"data: {\"id\":\"1\",").is_ok());
        assert!(acc
            .push_chunk_checked(b"\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")
            .is_ok());
        assert!(acc.has_any_output());

        let oversized = vec![b'x'; MAX_SSE_FRAME_BYTES + 1];
        assert!(acc.push_chunk_checked(&oversized).is_err());
        assert!(acc.buf.is_empty());
    }
}
