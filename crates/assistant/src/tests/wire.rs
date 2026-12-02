use serde_json::{Value, json};

use super::settings;
use crate::clip;
use crate::providers::{Endpoint, PRESETS, Protocol, Settings};
use crate::wire::{self, Method, Msg, ToolCall, ToolOutput};

fn body_of(req: &wire::HttpRequest) -> Value {
    serde_json::from_str(&req.body).unwrap()
}

fn header<'a>(req: &'a wire::HttpRequest, k: &str) -> Option<&'a str> {
    req.headers.iter().find(|(h, _)| h == k).map(|(_, v)| v.as_str())
}

#[test]
fn presets_are_chatgpt_and_claude() {
    let ids: Vec<(&str, &str, Protocol, &str, &str)> = PRESETS.iter().map(|p| (p.id, p.name, p.protocol, p.base_url, p.model)).collect();
    assert_eq!(
        ids,
        [
            ("chatgpt", "ChatGPT", Protocol::OpenAi, "https://api.openai.com/v1", "gpt-5"),
            ("claude", "Claude", Protocol::Anthropic, "https://api.anthropic.com/v1", "claude-sonnet-5-5"),
        ]
    );
    // No provider chosen yet: the first one.
    assert_eq!(Settings::default().provider_id(), "chatgpt");
    assert_eq!(Settings { provider: "nope".into(), ..Default::default() }.provider_id(), "chatgpt");
}

#[test]
fn settings_resolve_to_an_endpoint() {
    let ep = settings("claude").endpoint().unwrap();
    assert_eq!(
        (ep.protocol, ep.base_url.as_str(), ep.model.as_str(), ep.api_key.as_str(), ep.name),
        (Protocol::Anthropic, "https://api.anthropic.com/v1", "claude-sonnet-5-5", "test-key", "Claude")
    );
    let mut s = settings("chatgpt");
    s.current_mut().model = "  gpt-5-mini ".into();
    s.current_mut().api_key = " sk-1 ".into();
    let ep = s.endpoint().unwrap();
    assert_eq!((ep.model.as_str(), ep.api_key.as_str(), ep.name), ("gpt-5-mini", "sk-1", "ChatGPT"));
    // No key: a message naming the provider.
    let err = Settings { provider: "claude".into(), ..Default::default() }.endpoint().err().unwrap();
    assert!(err.contains("Claude") && err.contains("key"), "{err}");
    assert_eq!(clip("héllo wörld", 4), "héll…");
}

#[test]
fn settings_round_trip_through_json() {
    let mut s = settings("claude");
    s.current_mut().model = "claude-opus-5-5".into();
    let text = serde_json::to_string(&s).unwrap();
    let back: Settings = serde_json::from_str(&text).unwrap();
    assert!(back == s);
    // Unknown and missing fields are fine (stored by an older or newer version).
    let old: Settings = serde_json::from_str(r#"{"provider":"chatgpt","extra":1}"#).unwrap();
    assert_eq!(old.provider_id(), "chatgpt");
    let junk: Result<Settings, _> = serde_json::from_str("[1]");
    assert!(junk.is_err());
}

#[test]
fn anthropic_request_has_browser_header_and_tools() {
    let ep = settings("claude").endpoint().unwrap();
    let tools = [json!({"name": "get_text", "description": "Read", "inputSchema": {"type": "object"}})];
    let req = wire::build(&ep, "sys", &[Msg::User("hi".into())], &tools, false);
    assert_eq!((req.method, req.url.as_str()), (Method::Post, "https://api.anthropic.com/v1/messages"));
    assert_eq!(header(&req, "x-api-key"), Some("test-key"));
    assert_eq!(header(&req, "anthropic-version"), Some("2023-06-01"));
    assert_eq!(header(&req, "anthropic-dangerous-direct-browser-access"), Some("true"));
    let b = body_of(&req);
    assert_eq!(b["system"], "sys");
    assert_eq!(b["tools"][0], json!({"name": "get_text", "description": "Read", "input_schema": {"type": "object"}}));
    assert_eq!(b["messages"], json!([{"role": "user", "content": [{"type": "text", "text": "hi"}]}]));
    assert!(b.get("stream").is_none());
}

#[test]
fn stream_flag_sets_stream_true() {
    for p in ["chatgpt", "claude"] {
        let ep = settings(p).endpoint().unwrap();
        let b = body_of(&wire::build(&ep, "s", &[Msg::User("hi".into())], &[], true));
        assert_eq!(b["stream"], true, "{p}");
    }
}

#[test]
fn openai_wire_details() {
    let ep = |base: &str| Endpoint { protocol: Protocol::OpenAi, base_url: base.into(), model: "m".into(), api_key: "k".into(), name: "ChatGPT" };
    let msgs = [
        Msg::User("hi".into()),
        Msg::Assistant { text: String::new(), calls: vec![ToolCall { id: "c1".into(), name: "get_text".into(), args: json!({}) }] },
        Msg::Tools(vec![ToolOutput { id: "c1".into(), text: String::new(), is_error: false }]),
    ];
    let body = |base: &str| body_of(&wire::build(&ep(base), "sys", &msgs, &[], false));
    let openai = body("https://api.openai.com/v1");
    assert!(openai.get("max_tokens").is_none() && openai["max_completion_tokens"].is_u64());
    assert_eq!(openai["messages"][0], json!({"role": "system", "content": "sys"}));
    assert!(openai["messages"][2]["content"].is_null(), "a tool-call turn without text sends null");
    assert_eq!(openai["messages"][2]["tool_calls"][0]["function"], json!({"name": "get_text", "arguments": "{}"}));
    assert_eq!(openai["messages"][3], json!({"role": "tool", "tool_call_id": "c1", "content": "(no output)"}));
    let req = wire::build(&ep("https://api.openai.com/v1"), "s", &msgs, &[], false);
    assert_eq!(req.url, "https://api.openai.com/v1/chat/completions");
    assert_eq!(header(&req, "authorization"), Some("Bearer k"));
}

#[test]
fn anthropic_turns_alternate_after_a_cut_short_request() {
    let ep = settings("claude").endpoint().unwrap();
    let msgs = [
        Msg::User("first".into()),
        Msg::Assistant { text: String::new(), calls: vec![ToolCall { id: "t1".into(), name: "get_text".into(), args: json!([1]) }] },
        Msg::Tools(vec![ToolOutput { id: "t1".into(), text: "doc".into(), is_error: false }]),
        Msg::User("second".into()),
        Msg::User("third".into()),
    ];
    let b = body_of(&wire::build(&ep, "s", &msgs, &[], false));
    let roles: Vec<&str> = b["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    // Tool arguments are always an object; tool results come first in their turn.
    assert_eq!(b["messages"][1]["content"][0]["input"], json!({}));
    let kinds: Vec<&str> = b["messages"][2]["content"].as_array().unwrap().iter().map(|c| c["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["tool_result", "text", "text"]);
}

#[test]
fn parse_reads_both_formats() {
    let a = wire::parse(
        Protocol::Anthropic,
        r#"{"content":[{"type":"text","text":"a"},{"type":"tool_use","id":"t","name":"get_text","input":{"x":1}},{"type":"text","text":"b"}]}"#,
    )
    .unwrap();
    assert_eq!(a.text, "a\nb");
    assert_eq!(a.calls, [ToolCall { id: "t".into(), name: "get_text".into(), args: json!({"x": 1}) }]);
    let o = wire::parse(
        Protocol::OpenAi,
        r#"{"choices":[{"message":{"content":"hi","tool_calls":[{"function":{"name":"batch","arguments":"{broken"}}]}}]}"#,
    )
    .unwrap();
    assert_eq!(o.text, "hi");
    assert_eq!(o.calls, [ToolCall { id: "call_0".into(), name: "batch".into(), args: json!({}) }]);
    assert_eq!(wire::parse(Protocol::OpenAi, r#"{"error":{"message":"overloaded"}}"#).unwrap_err(), "overloaded");
}

#[test]
fn hostile_replies_never_panic() {
    let bodies = [
        "",
        "not json",
        "[]",
        "{}",
        r#"{"content": "x"}"#,
        r#"{"content": [{"type": "tool_use"}]}"#,
        r#"{"content": [{"type": "tool_use", "name": "execute", "input": [1, 2]}]}"#,
        r#"{"choices": []}"#,
        r#"{"choices": [{"message": {"tool_calls": [{"function": {"name": "batch", "arguments": "{broken"}}]}}]}"#,
        r#"{"error": {"message": "overloaded"}}"#,
        r#"{"error": "plain"}"#,
    ];
    for p in [Protocol::Anthropic, Protocol::OpenAi] {
        for b in bodies {
            let _ = wire::parse(p, b);
        }
    }
}

#[test]
fn models_request_shape() {
    let r = wire::models_request(&settings("claude").connection().unwrap());
    assert_eq!((r.method, r.url.as_str()), (Method::Get, "https://api.anthropic.com/v1/models?limit=1000"));
    assert!(r.body.is_empty());
    assert_eq!(header(&r, "x-api-key"), Some("test-key"));
    assert_eq!(header(&r, "anthropic-version"), Some("2023-06-01"));
    assert_eq!(header(&r, "anthropic-dangerous-direct-browser-access"), Some("true"));
    let o = wire::models_request(&settings("chatgpt").connection().unwrap());
    assert_eq!((o.method, o.url.as_str()), (Method::Get, "https://api.openai.com/v1/models"));
    assert_eq!(header(&o, "authorization"), Some("Bearer test-key"));
}

#[test]
fn connection_needs_no_model_but_a_key() {
    let mut s = settings("chatgpt");
    s.current_mut().model = " ".into();
    assert!(s.connection().is_ok());
    // An empty model falls back to the preset's.
    assert_eq!(s.endpoint().unwrap().model, "gpt-5");
    s.current_mut().api_key.clear();
    assert!(s.connection().is_err());
}

#[test]
fn parse_models_replies() {
    let anth = r#"{"data":[{"id":"claude-b","display_name":"B"},{"id":"claude-a"}],"has_more":false}"#;
    assert_eq!(wire::parse_models(anth).unwrap(), ["claude-a", "claude-b"]);
    let dup = r#"{"object":"list","data":[{"id":"gpt-5"},{"id":"gpt-5"},{"id":""},{"id":5},{}]}"#;
    assert_eq!(wire::parse_models(dup).unwrap(), ["gpt-5"]);
    assert_eq!(wire::parse_models(r#"{"error":{"message":"bad key"}}"#).unwrap_err(), "bad key");
    let many = format!(r#"{{"data":[{}]}}"#, (0..1500).map(|i| format!(r#"{{"id":"m{i}"}}"#)).collect::<Vec<_>>().join(","));
    assert_eq!(wire::parse_models(&many).unwrap().len(), 1000);
    let long = format!(r#"{{"data":[{{"id":"{}"}}]}}"#, "x".repeat(500));
    assert_eq!(wire::parse_models(&long).unwrap()[0].chars().count(), 200);
    for b in ["", "null", "[]", "{}", r#"{"data":null}"#, r#"{"data":"x"}"#, r#"{"data":[null,[],{"id":null}]}"#, r#"{"error":1}"#] {
        let _ = wire::parse_models(b);
    }
}

#[test]
fn blank_key_hides_the_key_and_a_cut_copy_of_it() {
    let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    assert_eq!(wire::blank_key(&format!("Incorrect API key provided: {key}."), key), "Incorrect API key provided: [your key].");
    // Some servers echo only the first part of the key.
    assert_eq!(wire::blank_key("bad key sk-proj-ABCDEFGHIJKL… check it", key), "bad key [your key]… check it");
    // Short keys and unrelated text are left alone; an empty key blanks nothing.
    assert_eq!(wire::blank_key("sk-proj-ABC is short", key), "sk-proj-ABC is short");
    assert_eq!(wire::blank_key("nothing here", ""), "nothing here");
}

#[test]
fn error_message_reads_both_shapes() {
    assert_eq!(wire::error_message(r#"{"error":{"type":"x","message":"Overloaded"}}"#), "Overloaded");
    assert_eq!(wire::error_message(r#"{"error":"plain"}"#), "plain");
    assert_eq!(wire::error_message("  <html>bad gateway</html> "), "<html>bad gateway</html>");
}
