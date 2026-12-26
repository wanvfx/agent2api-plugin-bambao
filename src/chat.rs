use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use super::{account, errors, models, signing, upstream};

#[derive(Default)]
struct Output {
    pending: Vec<Vec<u8>>,
    pending_size: usize,
    text: String,
    started: bool,
    complete: bool,
    normal_finish: bool,
    meaningful: bool,
    /// responses 转换器输出的 SSE 缓冲（跨块补齐事件边界）。
    sse_buf: Vec<u8>,
}

/// 找 `\n\n` 事件分隔的起点。
fn find_double_newline(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\n\n")
}

impl Output {
    fn start(&mut self) -> Result<()> {
        if !self.started { sdk::stream_head(200)?; self.started = true; }
        for bytes in self.pending.drain(..) { sdk::stream_bytes(&bytes)?; }
        self.pending_size = 0;
        Ok(())
    }

    fn event(&mut self, data: &str) -> Result<()> {
        if self.complete { return Ok(()); }
        if data.trim() == "[DONE]" {
            if !self.meaningful {
                return Err(Error::http(502, "Bambao 未返回有效内容、思考或工具调用"));
            }
            self.start()?;
            sdk::stream_bytes(b"data: [DONE]\n\n")?;
            self.complete = true;
            return Ok(());
        }
        let value: Value = serde_json::from_str(data).map_err(|_| Error::new("Bambao 流式事件格式无效"))?;
        if errors::business_error(&value) {
            return Err(errors::http_error(errors::status(&value).unwrap_or(502), &value));
        }
        let choices = value["choices"].as_array().ok_or_else(|| Error::new("Bambao 流式事件缺少 choices"))?;
        let mut decisive = false;
        for choice in choices {
            let delta = &choice["delta"];
            if let Some(content) = delta["content"].as_str() {
                self.meaningful |= !content.is_empty();
                if self.text.len().saturating_add(content.len()) <= 8192 { self.text.push_str(content); }
                else if !content.is_empty() { decisive = true; }
            }
            decisive |= delta["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty())
                || delta["reasoning_content"].as_str().is_some_and(|t| !t.is_empty())
                || delta["reasoning"].as_str().is_some_and(|t| !t.is_empty());
            if let Some(reason) = choice["finish_reason"].as_str() {
                if matches!(reason, "content_filter" | "safety") {
                    return Err(errors::http_error(403, &json!({ "code": "content_filter" })));
                }
                self.normal_finish = true;
            }
        }
        self.meaningful |= decisive;
        let bytes = format!("data: {data}\n\n").into_bytes();
        if self.started { sdk::stream_bytes(&bytes)?; return Ok(()); }
        self.pending_size += bytes.len();
        self.pending.push(bytes);
        if decisive || !self.text.is_empty() || self.normal_finish && self.meaningful || self.pending_size > 64 * 1024 {
            self.start()?;
        }
        Ok(())
    }

    /// 处理 openai-responses 协议的上游响应：
    /// 用宿主的协议转换器（capability: protocol.convert.v1）把 responses SSE 转成 chat SSE，
    /// 再交给同一个 Output 消费——这样下游看到的仍是标准 OpenAI chat 格式。
    fn consume_responses(&mut self, mut response: http::Response, model: &str) -> Result<()> {
        let content_type = response.headers["content-type"].as_str().unwrap_or("").to_ascii_lowercase();
        if content_type.contains("application/json") {
            // 非流式 JSON（含错误体）
            let value = response.json()?;
            if errors::business_error(&value) {
                return Err(errors::http_error(errors::status(&value).unwrap_or(502), &value));
            }
            return Err(Error::http(502, "Bambao 没有返回请求要求的流式回答"));
        }
        if content_type.contains("text/html") {
            return Err(Error::http(502, "Bambao 返回了网页而不是模型回答"));
        }
        let mut converter = sdk::protocol::Converter::new("responses", model)?;
        let mut decoder = SseDecoder::default();
        let mut ended = false;
        while let Some(bytes) = response.read()? {
            for raw in decoder.push(&bytes)? {
                let trimmed = raw.trim();
                if trimmed.is_empty() { continue; }
                let value: Value = if trimmed == "[DONE]" {
                    Value::Null
                } else {
                    serde_json::from_str(trimmed).map_err(|_| Error::new("Bambao 流式事件格式无效"))?
                };
                if !value.is_null() && errors::business_error(&value) {
                    return Err(errors::http_error(errors::status(&value).unwrap_or(502), &value));
                }
                let kind = value["type"].as_str().unwrap_or("");
                let event = format!("data: {trimmed}\n\n");
                let converted = converter.push(event.as_bytes())?;
                self.feed_chat(&converted)?;
                if kind == "response.completed" || kind == "response.incomplete" {
                    ended = true;
                    break;
                }
                if kind == "response.failed" {
                    return Err(Error::http(502, "Bambao Responses 未完成"));
                }
            }
            if ended { break; }
        }
        if !ended {
            return Err(Error::http(502, "Bambao 上游流提前中断，没有完整结束标记"));
        }
        let tail = converter.finish()?;
        self.feed_chat(&tail)?;
        // 补一个 [DONE] 收尾（与 chat 协议一致）
        if !self.complete {
            let _ = self.event("[DONE]");
        }
        Ok(())
    }

    /// 把转换器产出的 chat SSE 字节喂给现有的事件处理。
    /// 转换结果按 `\n\n` 分事件；不足一个事件的尾巴留在缓冲里，随下次 push 补齐。
    fn feed_chat(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() { return Ok(()); }
        self.sse_buf.extend_from_slice(bytes);
        loop {
            let Some(pos) = find_double_newline(&self.sse_buf) else { break; };
            let event = self.sse_buf.drain(..pos + 2).collect::<Vec<u8>>();
            let text = String::from_utf8_lossy(&event);
            for line in text.lines() {
                let line = line.trim();
                if let Some(payload) = line.strip_prefix("data:") {
                    let payload = payload.trim();
                    if payload.is_empty() { continue; }
                    if payload == "[DONE]" {
                        let _ = self.event("[DONE]");
                    } else {
                        self.event(payload)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn consume(&mut self, mut response: http::Response) -> Result<()> {
        let content_type = response.headers["content-type"].as_str().unwrap_or("").to_ascii_lowercase();
        if content_type.contains("application/json") {
            let value = response.json()?;
            if errors::business_error(&value) {
                return Err(errors::http_error(errors::status(&value).unwrap_or(502), &value));
            }
            let choices = value["choices"].as_array().ok_or_else(|| Error::new("Bambao 响应缺少 choices"))?;
            let text = choices.first().and_then(|c| c["message"]["content"].as_str()).unwrap_or("");
            if !text.is_empty() { self.meaningful = true; self.text = text.to_string(); }
            let mut chunk = value.clone();
            chunk["object"] = json!("chat.completion.chunk");
            chunk["choices"] = Value::Array(choices.iter().map(|choice| {
                let mut choice = choice.clone();
                choice["delta"] = choice["message"].clone();
                if let Some(choice) = choice.as_object_mut() { choice.remove("message"); }
                choice
            }).collect());
            self.event(&chunk.to_string())?;
            return self.event("[DONE]");
        }
        if content_type.contains("text/html") { return Err(Error::http(502, "Bambao 返回了网页而不是模型回答")); }
        let mut decoder = SseDecoder::default();
        while let Some(bytes) = response.read()? {
            for event in decoder.push(&bytes)? { self.event(&event)?; }
            if self.complete { return Ok(()); }
        }
        if !self.started && !self.meaningful {
            return Err(Error::http(502, "Bambao 上游流提前中断，未收到有效内容"));
        }
        Ok(())
    }
}

/// 请求体上限（字节）。超过则裁剪历史消息。
///
/// 实测（2026-12-20，deepseek-v4.1-flash-1017，直连网关）：
///   ≤0.45MB → 正常返回（首字节 20~36s，网关本身较慢）
///   1.07MB / 2.18MB → 首字节 65~80s 后**只发 `: PING` 保活、没有任何 data 事件**，
///                     最终客户端 300 秒超时断开（日志里的 408）。
/// 上限取 512KB，落在"能完成"与"挂起"之间。
const MAX_BODY_BYTES: usize = 512 * 1024;

/// 裁剪过大的 messages：保留第一条（system / 初始上下文）+ 从尾部往前尽量多的消息，
/// 直到再加一条就会超过预算。若保留段起始是 `tool`（工具调用链被切断），
/// 继续往前补到 `assistant`，避免上游因悬垂 tool 消息报错。
fn shrink_body(body: &mut Value) {
    let total = body.to_string().len();
    if total <= MAX_BODY_BYTES { return; }
    let Some(messages) = body["messages"].as_array() else { return };
    if messages.len() <= 2 { return; }

    // 固定部分 = 除 messages 外的所有字段（tools / max_tokens / model / stream …）
    let mut skeleton = body.clone();
    skeleton["messages"] = Value::Array(Vec::new());
    let fixed = skeleton.to_string().len();
    let budget = MAX_BODY_BYTES.saturating_sub(fixed).saturating_sub(128);

    let mut tail: Vec<usize> = Vec::new();
    let mut used = messages[0].to_string().len();
    let mut i = messages.len();
    while i > 1 {
        i -= 1;
        let size = messages[i].to_string().len();
        if used.saturating_add(size) > budget { break; }
        tail.push(i);
        used = used.saturating_add(size);
    }
    tail.reverse();
    let mut indices: Vec<usize> = Vec::with_capacity(tail.len() + 1);
    indices.push(0);
    indices.extend(tail);

    // 工具调用链保护
    while indices.len() > 1 && messages[indices[1]]["role"].as_str() == Some("tool") {
        let prev = indices[1].saturating_sub(1);
        if prev == 0 { break; }
        let size = messages[prev].to_string().len();
        if used.saturating_add(size) > MAX_BODY_BYTES { break; }
        indices.insert(1, prev);
        used = used.saturating_add(size);
    }

    body["messages"] = Value::Array(indices.iter().map(|&i| messages[i].clone()).collect());
}

pub fn forward(mut params: Value) -> Result<()> {
    let mut body = sdk::take_body(&mut params).unwrap_or(Value::Null);
    drop(params);
    if !body.is_object() { return Err(Error::http(400, "请求体必须是 JSON 对象")); }

    let requested = body["model"].as_str().filter(|m| !m.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::http(400, "请求缺少模型名称"))?;
    let wire = models::wire_id(&requested);
    body["model"] = json!(wire);

    // 请求瘦身：Bambao 网关对超大上下文处理极慢并最终挂起（实测 >1MB 时只回 : PING、
    // 300 秒无内容；≤0.45MB 可正常完成）。超限时保留 system + 最近若干条消息。
    shrink_body(&mut body);

    // 0.50.0：模型可声明 formats（如 gpt-6-astra 仅 openai-responses）。
    // 按模型的 formats 选协议；completions 直通，responses 经宿主协议转换。
    // 注意：resolve_model 可能触发目录刷新（进而续期 accessToken），
    // 所以凭据要在它**之后**才取，避免拿着已被轮换作废的 accessToken 去握手。
    let protocol = models::protocol_for(&models::resolve_model(&wire));
    let (access, gateway) = account::gateway_credential()?;
    let (url, path) = if protocol == "openai-responses" {
        ("/v1/responses", "/ai/api/v1/responses")
    } else {
        ("/v1/chat/completions", "/ai/api/v1/chat/completions")
    };

    // 强制流式，确保 usage 回传（Bambao 网关走 SSE）
    body["stream"] = json!(true);
    if protocol == "openai-completions" {
        if body.get("stream_options").is_none_or(Value::is_null) {
            body["stream_options"] = json!({ "include_usage": true });
        }
    } else {
        // 把 OpenAI chat 请求体转成 responses 请求体（宿主 capability: protocol.convert.v1）
        body = sdk::protocol::request("responses", &body, &wire)?;
    }

    let url = upstream::gateway_url(url);
    upstream::ensure_gateway(&url)?;
    let headers = signing::gateway_headers(&gateway, &access, "POST", path)?;
    let mut response = http::open("POST", &url, headers, Some(&body))?;

    // 与官方 SigningProxy 一致：401 ticket_expired 或 403 client_required 时强刷 ticket 重发一次。
    // 0.50.0 的 ticket(force) 还会把 accessExp 归零 → 重试前需强刷 accessToken。
    if response.status == 401 || response.status == 403 {
        let status_before = response.status;
        let probe = response.bytes(256 * 1024)?;
        if signing::is_ticket_expired(status_before, &probe) {
            signing::invalidate_ticket();
            // 强刷 accessToken（对应客户端 ticket(force) 的 accessExp=0）+ 重新握手
            let fresh_access = account::force_refresh()?;
            let fresh_gateway = account::gateway_credential()?.1;
            let headers = signing::gateway_headers(&fresh_gateway, &fresh_access, "POST", path)?;
            response = http::open("POST", &url, headers, Some(&body))?;
        } else {
            let error: Value = serde_json::from_slice(&probe).unwrap_or(Value::Null);
            return Err(errors::http_error(status_before, &error));
        }
    }
    if !(200..300).contains(&response.status) {
        let status = response.status;
        let bytes = response.bytes(1024 * 1024)?;
        let error: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        return Err(errors::http_error(status, &error));
    }
    let mut output = Output::default();
    let result = if protocol == "openai-responses" {
        output.consume_responses(response, &wire)
    } else {
        output.consume(response)
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if output.started => {
            sdk::stream_event(&errors::error_event(&error))?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}
