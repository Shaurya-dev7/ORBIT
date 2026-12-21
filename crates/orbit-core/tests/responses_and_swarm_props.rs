use orbit_core::{
    chat_response_to_responses_body, chat_sse_chunk_to_responses_sse_frames,
    format_swarm_discovery_directive, responses_request_to_chat_body, TaskId,
    DEFAULT_SWARM_DISCOVERY_MAX_CHARS,
};
use serde_json::json;
use uuid::Uuid;

#[test]
fn responses_request_translates_string_items_instructions_and_flat_tools() {
    let req = json!({
        "model": "nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b",
        "instructions": "Be concise.",
        "max_output_tokens": 256,
        "temperature": 0.2,
        "input": [
            { "role": "user", "content": [{ "type": "input_text", "text": "Hello" }] },
            { "type": "function_call", "call_id": "call_1", "name": "lookup", "arguments": "{\"q\":\"orbit\"}" },
            { "type": "function_call_output", "call_id": "call_1", "output": "ok" }
        ],
        "tools": [
            {
                "type": "function",
                "name": "lookup",
                "description": "Lookup docs",
                "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
            }
        ]
    });

    let chat = responses_request_to_chat_body(&req).expect("translate");
    assert_eq!(chat["max_tokens"], 256);
    assert_eq!(chat["messages"].as_array().unwrap().len(), 4);
    assert_eq!(chat["messages"][0]["role"], "system");
    assert_eq!(chat["messages"][1]["content"], "Hello");
    assert_eq!(chat["messages"][2]["tool_calls"][0]["id"], "call_1");
    assert_eq!(chat["messages"][3]["role"], "tool");
    assert_eq!(chat["tools"][0]["function"]["name"], "lookup");
}

#[test]
fn chat_response_and_sse_translate_to_responses_format() {
    let chat_resp = json!({
        "id": "chatcmpl-1",
        "model": "gpt-4o-mini",
        "choices": [{
            "index": 0,
            "finish_reason": "length",
            "message": { "role": "assistant", "content": "Partial output" }
        }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 7, "total_tokens": 19 }
    });
    let resp = chat_response_to_responses_body(&chat_resp, "resp_123", 1_760_000_000);
    assert_eq!(resp["id"], "resp_123");
    assert_eq!(resp["object"], "response");
    assert_eq!(resp["status"], "incomplete");
    assert_eq!(resp["output_text"], "Partial output");
    assert_eq!(resp["usage"]["input_tokens"], 12);
    assert_eq!(resp["usage"]["output_tokens"], 7);

    let mut seq = 0u64;
    let c1 = json!({
        "model": "gpt-4o-mini",
        "choices": [{ "delta": { "content": "Hi" }, "finish_reason": null }]
    });
    let f1 = chat_sse_chunk_to_responses_sse_frames(&c1, "resp_123", &mut seq);
    assert_eq!(f1.len(), 2);
    assert_eq!(f1[0].0, "response.created");
    assert_eq!(f1[1].0, "response.output_text.delta");
    assert_eq!(f1[1].1["delta"], "Hi");

    let c2 = json!({
        "model": "gpt-4o-mini",
        "choices": [{ "delta": {}, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 1 }
    });
    let f2 = chat_sse_chunk_to_responses_sse_frames(&c2, "resp_123", &mut seq);
    assert_eq!(f2.len(), 1);
    assert_eq!(f2[0].0, "response.completed");
    assert_eq!(f2[0].1["response"]["status"], "completed");
}

#[test]
fn swarm_discovery_directive_is_utf8_safe_and_bounded() {
    let tid = TaskId::from_uuid(Uuid::from_u128(7));
    let long_utf8 = "αβγδ ".repeat(500);
    let formatted = format_swarm_discovery_directive(
        "workflow.breakthroughs",
        tid,
        &json!({ "note": long_utf8 }),
        DEFAULT_SWARM_DISCOVERY_MAX_CHARS,
    );
    assert!(formatted.starts_with("[ORBIT_SWARM_DISCOVERY topic=workflow.breakthroughs"));
    assert!(formatted.chars().count() <= DEFAULT_SWARM_DISCOVERY_MAX_CHARS);
    assert!(formatted.ends_with("..."));
}
