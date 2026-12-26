use serde_json::{json, Value};
use std::collections::HashMap;

/// Translates an Anthropic `/v1/messages` JSON request into an OpenAI `/v1/chat/completions` JSON request.
pub fn anthropic_to_openai_request(
    anthropic_req: &Value,
    target_model: Option<&str>,
) -> Result<Value, String> {
    let model = target_model
        .map(|s| s.to_string())
        .or_else(|| {
            anthropic_req
                .get("model")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .ok_or_else(|| "missing model field".to_string())?;

    let mut openai_messages: Vec<Value> = Vec::new();

    if let Some(sys) = anthropic_req.get("system") {
        let sys_text = if let Some(s) = sys.as_str() {
            s.to_string()
        } else if let Some(arr) = sys.as_array() {
            arr.iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        if !sys_text.is_empty() {
            openai_messages.push(json!({ "role": "system", "content": sys_text }));
        }
    }

    if let Some(msgs) = anthropic_req.get("messages").and_then(|m| m.as_array()) {
        for msg in msgs {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            if let Some(text) = msg.get("content").and_then(|c| c.as_str()) {
                openai_messages.push(json!({ "role": role, "content": text }));
                continue;
            }
            let Some(blocks) = msg.get("content").and_then(|c| c.as_array()) else {
                continue;
            };

            let mut text_parts = Vec::new();
            let mut tool_calls = Vec::new();
            let mut tool_results = Vec::new();

            for block in blocks {
                let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match btype {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                            text_parts.push(t.to_string());
                        }
                    }
                    "tool_use" => {
                        let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("call_1");
                        let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": input.to_string()
                            }
                        }));
                    }
                    "tool_result" => {
                        let call_id = block
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_1");
                        let content_str = match block.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(arr)) => arr
                                .iter()
                                .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
                                .collect::<Vec<_>>()
                                .join("\n"),
                            Some(other) => other.to_string(),
                            None => String::new(),
                        };
                        tool_results.push(json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": content_str
                        }));
                    }
                    _ => {}
                }
            }

            if !text_parts.is_empty() || !tool_calls.is_empty() {
                let mut m = json!({
                    "role": role,
                    "content": text_parts.join("\n")
                });
                if !tool_calls.is_empty() {
                    m["tool_calls"] = json!(tool_calls);
                }
                openai_messages.push(m);
            }
            for tr in tool_results {
                openai_messages.push(tr);
            }
        }
    }

    let mut payload = json!({
        "model": model,
        "messages": openai_messages,
        "stream": anthropic_req.get("stream").and_then(|s| s.as_bool()).unwrap_or(false),
    });

    if let Some(max_tokens) = anthropic_req.get("max_tokens").and_then(|v| v.as_u64()) {
        payload["max_tokens"] = json!(max_tokens);
    }
    if let Some(temp) = anthropic_req.get("temperature").and_then(|v| v.as_f64()) {
        payload["temperature"] = json!(temp);
    }
    if let Some(top_p) = anthropic_req.get("top_p").and_then(|v| v.as_f64()) {
        payload["top_p"] = json!(top_p);
    }

    if let Some(tools) = anthropic_req.get("tools").and_then(|t| t.as_array()) {
        let mut oa_tools = Vec::new();
        for tool in tools {
            let Some(name) = tool.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            let desc = tool
                .get("description")
                .cloned()
                .unwrap_or_else(|| json!(""));
            let params = tool
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            oa_tools.push(json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": desc,
                    "parameters": params
                }
            }));
        }
        if !oa_tools.is_empty() {
            payload["tools"] = json!(oa_tools);
        }
    }

    if let Some(choice) = anthropic_req.get("tool_choice") {
        let ctype = choice.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ctype {
            "auto" => payload["tool_choice"] = json!("auto"),
            "any" => payload["tool_choice"] = json!("required"),
            "tool" => {
                if let Some(name) = choice.get("name").and_then(|n| n.as_str()) {
                    payload["tool_choice"] = json!({
                        "type": "function",
                        "function": { "name": name }
                    });
                }
            }
            _ => {}
        }
    }

    Ok(payload)
}

/// Translates a non-streaming OpenAI chat completion JSON response to Anthropic `/v1/messages` format.
pub fn openai_to_anthropic_response(model: &str, openai_json: &Value) -> Value {
    let mut content_blocks: Vec<Value> = Vec::new();
    let msg = openai_json
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"));

    if let Some(m) = msg {
        if let Some(txt) = m.get("content").and_then(|c| c.as_str()) {
            if !txt.is_empty() {
                content_blocks.push(json!({ "type": "text", "text": txt }));
            }
        }
        if let Some(calls) = m.get("tool_calls").and_then(|c| c.as_array()) {
            for call in calls {
                let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("call_1");
                let func = call.get("function");
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args_str = func
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let input: Value = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                content_blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input
                }));
            }
        }
    }

    let has_tool = content_blocks
        .iter()
        .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use"));

    json!({
        "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
        "type": "message",
        "role": "assistant",
        "content": content_blocks,
        "model": model,
        "stop_reason": if has_tool { "tool_use" } else { "end_turn" },
        "stop_sequence": null,
        "usage": {
            "input_tokens": openai_json.get("usage").and_then(|u| u.get("prompt_tokens")).and_then(|n| n.as_u64()).unwrap_or(0),
            "output_tokens": openai_json.get("usage").and_then(|u| u.get("completion_tokens")).and_then(|n| n.as_u64()).unwrap_or(0)
        }
    })
}

/// Stateful OpenAI SSE -> Anthropic SSE stream translator supporting text and tool_use deltas.
pub struct AnthropicSseTranslator {
    model: String,
    msg_id: String,
    started: bool,
    finished: bool,
    next_block_index: usize,
    text_block_index: Option<usize>,
    text_block_closed: bool,
    tool_block_map: HashMap<usize, usize>,
    output_tokens: usize,
}

impl AnthropicSseTranslator {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            msg_id: format!("msg_{}", uuid::Uuid::new_v4().simple()),
            started: false,
            finished: false,
            next_block_index: 0,
            text_block_index: None,
            text_block_closed: false,
            tool_block_map: HashMap::new(),
            output_tokens: 0,
        }
    }

    fn format_event(event_name: &str, data: Value) -> String {
        format!("event: {}\ndata: {}\n\n", event_name, data)
    }

    pub fn ensure_started(&mut self) -> Vec<String> {
        if self.started {
            return Vec::new();
        }
        self.started = true;
        vec![Self::format_event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": self.msg_id,
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": self.model,
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": 0, "output_tokens": 0 }
                }
            }),
        )]
    }

    pub fn feed_line(&mut self, raw_line: &str) -> Vec<String> {
        let mut out = self.ensure_started();
        if self.finished {
            return out;
        }

        let trimmed = raw_line.trim();
        if !trimmed.starts_with("data:") {
            return out;
        }
        let data_part = trimmed.trim_start_matches("data:").trim();
        if data_part == "[DONE]" {
            out.extend(self.finish());
            return out;
        }

        let Ok(json) = serde_json::from_str::<Value>(data_part) else {
            return out;
        };
        let Some(delta) = json
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
        else {
            return out;
        };

        if let Some(txt) = delta.get("content").and_then(|s| s.as_str()) {
            if !txt.is_empty() {
                let idx = match self.text_block_index {
                    Some(i) => i,
                    None => {
                        let i = self.next_block_index;
                        self.next_block_index += 1;
                        self.text_block_index = Some(i);
                        out.push(Self::format_event(
                            "content_block_start",
                            json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": { "type": "text", "text": "" }
                            }),
                        ));
                        i
                    }
                };
                self.output_tokens += 1;
                out.push(Self::format_event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": { "type": "text_delta", "text": txt }
                    }),
                ));
            }
        }

        if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
            if let Some(t_idx) = self.text_block_index {
                if !self.text_block_closed {
                    self.text_block_closed = true;
                    out.push(Self::format_event(
                        "content_block_stop",
                        json!({ "type": "content_block_stop", "index": t_idx }),
                    ));
                }
            }

            for call in calls {
                let oa_idx = call.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                let block_idx = if let Some(&existing) = self.tool_block_map.get(&oa_idx) {
                    existing
                } else {
                    let new_idx = self.next_block_index;
                    self.next_block_index += 1;
                    self.tool_block_map.insert(oa_idx, new_idx);
                    let id = call
                        .get("id")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("toolu_{}", uuid::Uuid::new_v4().simple()));
                    let name = call
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("");
                    out.push(Self::format_event(
                        "content_block_start",
                        json!({
                            "type": "content_block_start",
                            "index": new_idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": {}
                            }
                        }),
                    ));
                    new_idx
                };

                if let Some(args_chunk) = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|s| s.as_str())
                {
                    if !args_chunk.is_empty() {
                        self.output_tokens += 1;
                        out.push(Self::format_event(
                            "content_block_delta",
                            json!({
                                "type": "content_block_delta",
                                "index": block_idx,
                                "delta": {
                                    "type": "input_json_delta",
                                    "partial_json": args_chunk
                                }
                            }),
                        ));
                    }
                }
            }
        }

        out
    }

    pub fn finish(&mut self) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        let mut out = self.ensure_started();
        self.finished = true;

        if self.text_block_index.is_none() && self.tool_block_map.is_empty() {
            out.push(Self::format_event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": { "type": "text", "text": "" }
                }),
            ));
            self.text_block_index = Some(0);
        }

        if let Some(t_idx) = self.text_block_index {
            if !self.text_block_closed {
                self.text_block_closed = true;
                out.push(Self::format_event(
                    "content_block_stop",
                    json!({ "type": "content_block_stop", "index": t_idx }),
                ));
            }
        }

        let mut tool_indices: Vec<usize> = self.tool_block_map.values().copied().collect();
        tool_indices.sort_unstable();
        for idx in tool_indices {
            out.push(Self::format_event(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": idx }),
            ));
        }

        let stop_reason = if self.tool_block_map.is_empty() {
            "end_turn"
        } else {
            "tool_use"
        };
        out.push(Self::format_event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": { "output_tokens": self.output_tokens }
            }),
        ));
        out.push(Self::format_event(
            "message_stop",
            json!({ "type": "message_stop" }),
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_anthropic_tool_request_and_sse_stream() {
        let req = json!({
            "model": "claude-sonnet-4-5",
            "system": "Be concise.",
            "max_tokens": 1024,
            "stream": true,
            "tools": [{
                "name": "read_file",
                "description": "Read a file",
                "input_schema": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }
            }],
            "tool_choice": { "type": "any" },
            "messages": [{ "role": "user", "content": "Read Cargo.toml" }]
        });

        let oa = anthropic_to_openai_request(&req, Some("qwen2.5-coder:32b")).unwrap();
        assert_eq!(oa["model"], "qwen2.5-coder:32b");
        assert_eq!(oa["tool_choice"], "required");
        assert_eq!(oa["tools"][0]["function"]["name"], "read_file");

        let mut translator = AnthropicSseTranslator::new("claude-sonnet-4-5");
        let lines = [
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_99","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Cargo.toml\"}"}}]}}]}"#,
            "data: [DONE]",
        ];

        let mut events = Vec::new();
        for line in lines {
            events.extend(translator.feed_line(line));
        }
        let joined = events.join("");
        assert!(joined.contains("event: message_start"));
        assert!(joined.contains("event: content_block_start"));
        assert!(joined.contains("\"type\":\"tool_use\""));
        assert!(joined.contains("\"type\":\"input_json_delta\""));
        assert!(joined.contains("event: content_block_stop"));
        assert!(joined.contains("\"stop_reason\":\"tool_use\""));
        assert!(joined.contains("event: message_stop"));
    }
}
