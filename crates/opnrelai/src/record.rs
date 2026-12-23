//! Keeps a copy of a response as it streams past, and makes sense of it afterwards.
use crate::{pricing::Usage, snapshot::Api, sse, translate::merge};
use bytes::Bytes;
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Past this, only the end of the response is kept, where the token counts are.
const KEEP: usize = 16 * 1024 * 1024;
const KEEP_TAIL: usize = 256 * 1024;

/// Chunks are shared with the client's copy, so capturing costs memory only while they are kept.
#[derive(Default)]
pub struct Capture {
    chunks: VecDeque<Bytes>,
    size: usize,
    pub truncated: bool,
}

impl Capture {
    pub fn push(&mut self, chunk: Bytes) {
        self.size += chunk.len();
        self.chunks.push_back(chunk);
        self.truncated |= self.size > KEEP;
        while self.truncated && self.size > KEEP_TAIL && self.chunks.len() > 1 {
            self.size -= self.chunks.pop_front().map_or(0, |c| c.len());
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size);
        self.chunks.iter().for_each(|c| out.extend_from_slice(c));
        out
    }

    /// Whether the provider had said everything, for clients that hang up as soon as they know.
    pub fn looks_complete(&self) -> bool {
        let tail: Vec<u8> = self.chunks.iter().rev().take(3).rev().flat_map(|c| c.iter().copied()).collect();
        [&b"data: [DONE]"[..], b"\"message_stop\""].iter().any(|end| tail.windows(end.len()).any(|w| w == *end))
            || tail.windows(26).any(|w| w == b"event: response.completed\n")
    }
}

/// Turns an event stream back into the response the provider would have sent without streaming.
pub fn rebuild(api: Api, raw: &[u8]) -> Option<Value> {
    let mut events = Vec::new();
    let mut splitter = sse::Splitter::default();
    splitter.push(raw, |e| events.extend(sse::json(e)));
    splitter.finish(|e| events.extend(sse::json(e)));
    match api {
        Api::Messages | Api::CountTokens => rebuild_messages(events),
        Api::Responses | Api::Compact => rebuild_responses(events),
        Api::Chat | Api::Completions | Api::Embeddings => rebuild_chat(events),
        Api::Tool | Api::Script => None,
    }
}

fn append(into: &mut Value, more: &Value) {
    if let Some(more) = more.as_str() {
        match into {
            Value::String(s) => s.push_str(more),
            _ => *into = more.into(),
        }
    }
}

fn at(list: &mut Vec<Value>, index: u64) -> &mut Value {
    // A provider's index is not to be trusted with our memory.
    let index = (index as usize).min(list.len()).min(1023);
    if index == list.len() {
        list.push(json!({}));
    }
    &mut list[index]
}

fn rebuild_chat(events: Vec<Value>) -> Option<Value> {
    let mut out = json!({});
    let mut choices: Vec<Value> = Vec::new();
    for e in events {
        merge(&mut out, &e);
        for c in e["choices"].as_array().into_iter().flatten() {
            let choice = at(&mut choices, c["index"].as_u64().unwrap_or(0));
            if !c["finish_reason"].is_null() {
                choice["finish_reason"] = c["finish_reason"].clone();
            }
            if c["text"].is_string() {
                append(&mut choice["text"], &c["text"]);
            }
            let Some(delta) = c["delta"].as_object() else { continue };
            let message = &mut choice["message"];
            for (k, v) in delta {
                match (k.as_str(), v) {
                    (_, Value::Null) => {}
                    ("role", _) => message["role"] = v.clone(),
                    ("tool_calls", Value::Array(calls)) => {
                        if !message["tool_calls"].is_array() {
                            message["tool_calls"] = json!([]);
                        }
                        let list = message["tool_calls"].as_array_mut().expect("just made it one");
                        for call in calls {
                            let into = at(list, call["index"].as_u64().unwrap_or(0));
                            for key in ["id", "type"] {
                                if call[key].is_string() {
                                    into[key] = call[key].clone();
                                }
                            }
                            for key in ["name", "arguments"] {
                                if call["function"][key].is_string() {
                                    append(&mut into["function"][key], &call["function"][key]);
                                }
                            }
                        }
                    }
                    (_, Value::String(_)) => append(&mut message[k], v),
                    _ => message[k] = v.clone(),
                }
            }
        }
    }
    let known = out.as_object().is_some_and(|o| !o.is_empty());
    if !choices.is_empty() {
        out["choices"] = choices.into();
        if out["object"] == "chat.completion.chunk" {
            out["object"] = "chat.completion".into();
        }
    }
    known.then_some(out)
}

fn rebuild_responses(events: Vec<Value>) -> Option<Value> {
    let mut last = None;
    let mut said = Value::Null;
    for mut e in events {
        if e["type"] == "response.output_text.delta" {
            append(&mut said, &e["delta"]);
        }
        if e["response"].is_object() {
            last = Some(e["response"].take());
        } else if e["type"] == "error" {
            last = Some(e);
        }
    }
    // The final event carries everything. Without one, show the text that did arrive.
    if let Some(r) = &mut last
        && r["output"].as_array().is_none_or(Vec::is_empty)
        && said.is_string()
    {
        r["output"] =
            json!([{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": said }] }]);
    }
    last
}

fn rebuild_messages(events: Vec<Value>) -> Option<Value> {
    let mut out: Option<Value> = None;
    let mut content: Vec<Value> = Vec::new();
    for mut e in events {
        let index = e["index"].as_u64().unwrap_or(0);
        match e["type"].as_str().unwrap_or("") {
            "message_start" => out = Some(e["message"].take()),
            "content_block_start" => *at(&mut content, index) = e["content_block"].take(),
            "content_block_delta" => {
                let block = at(&mut content, index);
                let d = &e["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => append(&mut block["text"], &d["text"]),
                    "thinking_delta" => append(&mut block["thinking"], &d["thinking"]),
                    "signature_delta" => append(&mut block["signature"], &d["signature"]),
                    "input_json_delta" => append(&mut block["_json"], &d["partial_json"]),
                    "citations_delta" => {
                        if !block["citations"].is_array() {
                            block["citations"] = json!([]);
                        }
                        block["citations"].as_array_mut().expect("just made it one").push(d["citation"].clone());
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(m) = &mut out {
                    merge(m, &e["delta"]);
                    merge(&mut m["usage"], &e["usage"]);
                }
            }
            "error" if out.is_none() => out = Some(e),
            _ => {}
        }
    }
    let mut out = out?;
    for block in &mut content {
        if let Some(Value::String(raw)) = block.as_object_mut().and_then(|b| b.remove("_json")) {
            // Input cut off part way is shown as the text it was.
            block["input"] = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
        }
    }
    if !content.is_empty() {
        out["content"] = content.into();
    }
    Some(out)
}

/// Token counts from a complete response, or None when it has none.
pub fn usage(res: &Value) -> Option<Usage> {
    let u = res.get("usage").filter(|u| u.is_object())?;
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let charged = u["cost"].as_f64().filter(|c| c.is_finite() && *c >= 0.0);
    Some(if u["prompt_tokens"].is_number() {
        let d = &u["prompt_tokens_details"];
        Usage {
            input: n(&u["prompt_tokens"]),
            cache_read: n(&d["cached_tokens"]),
            cache_write: n(&d["cache_write_tokens"]),
            cache_write_1h: 0,
            output: n(&u["completion_tokens"]),
            reasoning: n(&u["completion_tokens_details"]["reasoning_tokens"]),
            charged,
        }
    } else if u["input_tokens_details"].is_object() || res["object"] == "response" {
        let d = &u["input_tokens_details"];
        Usage {
            input: n(&u["input_tokens"]),
            cache_read: n(&d["cached_tokens"]),
            cache_write: n(&d["cache_write_tokens"]),
            cache_write_1h: 0,
            output: n(&u["output_tokens"]),
            reasoning: n(&u["output_tokens_details"]["reasoning_tokens"]),
            charged,
        }
    } else if u["input_tokens"].is_number() {
        // Anthropic counts cached tokens separately instead of as part of the input.
        let (cache_read, cache_write) = (n(&u["cache_read_input_tokens"]), n(&u["cache_creation_input_tokens"]));
        Usage {
            input: n(&u["input_tokens"]) + cache_read + cache_write,
            cache_read,
            cache_write,
            cache_write_1h: n(&u["cache_creation"]["ephemeral_1h_input_tokens"]),
            output: n(&u["output_tokens"]),
            reasoning: n(&u["output_tokens_details"]["thinking_tokens"]),
            charged,
        }
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_usage_from_every_api() {
        let chat = json!({ "usage": { "prompt_tokens": 100, "completion_tokens": 5, "prompt_tokens_details": { "cached_tokens": 60 }, "cost": 0.5 } });
        let want = Usage { input: 100, cache_read: 60, output: 5, charged: Some(0.5), ..Default::default() };
        assert_eq!(usage(&chat).unwrap(), want);
        let responses = json!({ "object": "response", "usage": { "input_tokens": 100, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 60 } } });
        assert_eq!(usage(&responses).unwrap(), Usage { charged: None, ..want.clone() });
        let messages = json!({ "usage": { "input_tokens": 40, "output_tokens": 5, "cache_read_input_tokens": 60 } });
        assert_eq!(usage(&messages).unwrap(), Usage { charged: None, ..want });
        assert_eq!(usage(&json!({ "input_tokens": 3 })), None);
    }

    #[test]
    fn long_captures_keep_the_end() {
        let mut c = Capture::default();
        for _ in 0..(KEEP / 1000 + 10) {
            c.push(Bytes::from(vec![b'x'; 1000]));
        }
        c.push(Bytes::from_static(b"data: [DONE]\n\n"));
        assert!(c.truncated && c.size() <= KEEP_TAIL && c.looks_complete());
    }

    #[test]
    fn unfinished_responses_stream_keeps_its_text() {
        let raw = b"data: {\"type\":\"response.created\",\"response\":{\"object\":\"response\",\"output\":[]}}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n";
        assert_eq!(rebuild(Api::Responses, raw).unwrap()["output"][0]["content"][0]["text"], "Hi");
    }
}
