use serde_json::json;

use crate::providers::Protocol;
use crate::sse::{Delta, Stream};
use crate::wire::{Reply, ToolCall};

const ANTHROPIC: &str = concat!(
    "event: message_start\n",
    r#"data: {"type":"message_start","message":{"id":"msg_1","content":[],"usage":{"input_tokens":10}}}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
    "\n\n",
    "event: ping\ndata: {\"type\": \"ping\"}\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Héllo"}}"#,
    "\n\n",
    "event: content_block_delta\r\n",
    r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" wörld ✓"}}"#,
    "\r\n\r\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":0}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"list_commands","input":{}}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"que"}}"#,
    "\n\n",
    "event: content_block_delta\n",
    r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"ry\": \"bold\"}"}}"#,
    "\n\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":1}"#,
    "\n\n",
    "event: content_block_start\n",
    r#"data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_2","name":"get_text","input":{}}}"#,
    "\n\n",
    "event: content_block_stop\n",
    r#"data: {"type":"content_block_stop","index":2}"#,
    "\n\n",
    "event: message_delta\n",
    r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":15}}"#,
    "\n\n",
    "event: message_stop\n",
    r#"data: {"type":"message_stop"}"#,
    "\n\n",
);

const OPENAI: &str = concat!(
    r#"data: {"id":"c","choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"content":"Héllo"}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"content":" wörld ✓"}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"list_commands","arguments":""}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"query\""}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"get_text","arguments":"{}"}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":":\"bold\"}"}}]}}]}"#,
    "\n\n",
    r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
    "\n\n",
    "data: [DONE]\n\n",
);

fn expected(first: &str, second: &str) -> Reply {
    Reply {
        text: "Héllo wörld ✓".into(),
        calls: vec![
            ToolCall { id: first.into(), name: "list_commands".into(), args: json!({"query": "bold"}) },
            ToolCall { id: second.into(), name: "get_text".into(), args: json!({}) },
        ],
    }
}

/// Feed `body` in two pieces split at byte `at`; the text deltas and the reply.
fn run(protocol: Protocol, body: &[u8], at: usize) -> (String, Result<Reply, String>) {
    let mut s = Stream::new(protocol);
    let mut shown = String::new();
    for part in [&body[..at], &body[at..]] {
        for Delta::Text(t) in s.push(part) {
            shown.push_str(&t);
        }
    }
    (shown, s.finish())
}

#[test]
fn sse_anthropic_text_and_tool_use_any_split() {
    let body = ANTHROPIC.as_bytes();
    for at in 0..=body.len() {
        let (shown, reply) = run(Protocol::Anthropic, body, at);
        assert_eq!(shown, "Héllo wörld ✓", "split at {at}");
        assert_eq!(reply.unwrap(), expected("toolu_1", "toolu_2"), "split at {at}");
    }
}

#[test]
fn sse_openai_text_and_tool_calls_any_split() {
    let body = OPENAI.as_bytes();
    for at in 0..=body.len() {
        let (shown, reply) = run(Protocol::OpenAi, body, at);
        assert_eq!(shown, "Héllo wörld ✓", "split at {at}");
        assert_eq!(reply.unwrap(), expected("call_1", "call_2"), "split at {at}");
    }
}

#[test]
fn sse_anthropic_text_blocks_are_joined_by_a_line_break() {
    let body = concat!(
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"a"}}"#,
        "\n\n",
        r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":"b"}}"#,
        "\n\n",
        r#"data: {"type":"message_stop"}"#,
        "\n\n",
    );
    let (shown, reply) = run(Protocol::Anthropic, body.as_bytes(), 0);
    assert_eq!(shown, "a\nb");
    assert_eq!(reply.unwrap().text, "a\nb");
}

#[test]
fn sse_error_event_is_an_error() {
    let body = concat!(
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        "\n\n",
        "event: error\n",
        r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        "\n\n",
    );
    assert_eq!(run(Protocol::Anthropic, body.as_bytes(), 3).1.unwrap_err(), "Overloaded");
    let openai = "data: {\"error\":{\"message\":\"Rate limit\"}}\n\n";
    assert_eq!(run(Protocol::OpenAi, openai.as_bytes(), 0).1.unwrap_err(), "Rate limit");
}

#[test]
fn a_plain_json_body_is_read_as_a_whole_reply() {
    // A server that ignores `stream` (or a proxy) answers with one JSON body.
    let (shown, reply) = run(Protocol::OpenAi, br#"{"choices":[{"message":{"content":"whole"}}]}"#, 5);
    assert_eq!(shown, "");
    assert_eq!(reply.unwrap().text, "whole");
    let err = run(Protocol::Anthropic, br#"{"type":"error","error":{"message":"bad key"}}"#, 0).1;
    assert_eq!(err.unwrap_err(), "bad key");
}

#[test]
fn a_stream_cut_off_before_the_end_is_an_error() {
    let body = ANTHROPIC.as_bytes();
    let cut = ANTHROPIC.find("event: message_stop").unwrap();
    let (_, reply) = run(Protocol::Anthropic, &body[..cut], 0);
    assert!(reply.unwrap_err().contains("ended early"));
    let cut = OPENAI.find("data: [DONE]").unwrap();
    // OpenAI without [DONE] but with a finish_reason is complete; without either it is cut off.
    assert!(run(Protocol::OpenAi, &OPENAI.as_bytes()[..cut], 0).1.is_ok());
    let early = OPENAI.find("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish").unwrap();
    assert!(run(Protocol::OpenAi, &OPENAI.as_bytes()[..early], 0).1.unwrap_err().contains("ended early"));
}

#[test]
fn hostile_streams_never_panic() {
    let events = [
        "data: \n\n",
        "data: null\n\n",
        "data: []\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":99,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"x\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":-1,\"content_block\":{\"type\":\"tool_use\"}}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":18446744073709551615,\"function\":{\"arguments\":\"x\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":5000000}]}}]}\n\n",
        "\u{0}\u{1}\n\n\n\n",
        "data: \u{FFFF}\n\n",
    ];
    for p in [Protocol::Anthropic, Protocol::OpenAi] {
        let mut s = Stream::new(p);
        for e in events {
            let _ = s.push(e.as_bytes());
        }
        let _ = s.push(&[0xff, 0xfe, b'\n', b'\n']);
        let _ = s.finish();
    }
}
