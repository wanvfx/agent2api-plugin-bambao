use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

use super::{account, upstream};

/// 静态兜底模型（对齐 Bambao 服务端 2027-01-01 目录，共 9 个）。
///
/// ⚠️ **只在「远程目录拉取失败」或「冷启动缓存为空」时使用**，宿主会在拿到远程目录后覆盖。
/// 服务端增删模型后**必须同步这里**，否则会出现：
///   · 残留已下线模型 —— 用户选了必然调用失败（比缺失更危险）
///   · 缺少新增模型 —— 用户想用却看不到
/// 每次改完请跑 `scripts/verify-abi.mjs` 的目录断言。
pub fn default_models() -> Value {
    json!([
        { "id": "Bambao-Free",              "name": "Bambao Free",               "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "claude-haiku-5-5",         "name": "Claude Haiku 5.5",          "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "claude-opus-5-5",          "name": "Claude Opus 5.5",           "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "claude-sonnet-5-5",        "name": "Claude Sonnet 5.5",         "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "deepseek-v4.1-flash-1017", "name": "DeepSeek V4.1 Flash (1017)", "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "deepseek-v4.1-flash-1214", "name": "DeepSeek V4.1 Flash (1214)", "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "glm-5.3-flash",            "name": "GLM 5.3 Flash",             "context_length": 1000000, "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "gpt-6.1-sol",              "name": "GPT 6.1 Sol",               "context_length": 270000,  "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true },
        { "id": "gpt-6.3-astra",            "name": "GPT 6.3 Astra",             "context_length": 270000,  "maxTokens": 64000, "supportsToolCall": true, "supportsImages": true, "supportsReasoning": true }
    ])
}

/// 模型 id → 友好显示名。
///
/// Bambao 服务端的 `/api/v1/gateway/config` **不返回 `name` 字段**（实测 2027-01-01），
/// 插件原先直接用 id 兜底，面板上就显示成 `deepseek-v4.1-flash-1214` 这种原始 id。
/// 这里补一份映射表，未命中的仍用 id（新模型不会出错）。
fn friendly_name(id: &str) -> String {
    let mapped = match id {
        "Bambao-Free"              => "Bambao Free",
        "claude-haiku-5-5"         => "Claude Haiku 5.5",
        "claude-opus-5-5"          => "Claude Opus 5.5",
        "claude-sonnet-5-5"        => "Claude Sonnet 5.5",
        "deepseek-v4.1-flash-1017" => "DeepSeek V4.1 Flash (1017)",
        "deepseek-v4.1-flash-1214" => "DeepSeek V4.1 Flash (1214)",
        "glm-5.3-flash"            => "GLM 5.3 Flash",
        "gpt-6.1-sol"              => "GPT 6.1 Sol",
        "gpt-6.3-astra"            => "GPT 6.3 Astra",
        _ => return id.to_string(),
    };
    mapped.to_string()
}

pub fn cached() -> Result<Value> {
    let list = sdk::catalog::cached()?;
    Ok(if list.is_object() { list } else { json!({ "models": [], "meta": { "remote": false, "refreshed_at": 0 } }) })
}

/// `models.list`：先读缓存，缓存为空时回退静态兜底。
///
/// 关键：**绝不能返回空目录**。宿主的 `rpc_cache` 会把「已确认的空目录」也持久化
/// （见宿主 `rpc_cache.rs` 的 `restore()`：`// 已确认的空目录也恢复，不复活静态或上次模型`），
/// 一旦写进去，静态兜底就再也用不上了，用户会看到「插件有账号但没有模型」。
pub fn list() -> Result<Value> {
    let cached = cached()?;
    let has_models = cached["models"].as_array().is_some_and(|items| !items.is_empty());
    if has_models {
        return Ok(cached);
    }
    Ok(json!({
        "models": default_models(),
        "meta": { "remote": false, "refreshed_at": 0, "fallback": true }
    }))
}

/// 模型 ID 直接可用（Bambao 目录 ID 即网关模型 ID），无需额外映射。
pub fn wire_id(requested: &str) -> String {
    requested.trim().to_string()
}

fn model(item: &Value) -> Option<Value> {
    let id = item["id"].as_str()?.trim();
    if id.is_empty() { return None; }
    // 服务端不返回 name，命中映射表就用友好名，否则退回 id（新模型不会出错）。
    let name = item["name"].as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| friendly_name(id));
    let mut value = json!({
        "id": id, "name": name,
        "supportsToolCall": true,
        "supportsImages": item["vision"].as_bool().unwrap_or(false),
        "supportsVideo": false,
        "supportsReasoning": item["reasoning"].as_bool().unwrap_or(false)
    });
    if let Some(context) = item["contextWindow"].as_i64().filter(|n| *n > 0) {
        value["maxInputTokens"] = json!(context);
    }
    if let Some(max) = item["maxTokens"].as_i64().filter(|n| *n > 0) {
        value["maxOutputTokens"] = json!(max);
    }
    // 0.50.0 起网关可能给模型声明 formats（只在这些协议下可用，如 gpt-6-astra 仅 openai-responses）。
    // 原样带给宿主，同时留作本插件选择协议的依据。
    if let Some(formats) = item["formats"].as_array().filter(|list| !list.is_empty()) {
        value["formats"] = Value::Array(formats.clone());
    }
    Some(value)
}

/// 从缓存目录里按 id 取模型条目（找不到返回空对象，此时协议回退 completions）。
pub fn cached_model(id: &str) -> Value {
    if let Ok(list) = cached() {
        if let Some(items) = list["models"].as_array() {
            if let Some(found) = items.iter().find(|m| m["id"].as_str() == Some(id)) {
                return found.clone();
            }
        }
    }
    Value::Object(Default::default())
}

/// 取模型条目；缓存里没有时刷新一次目录再找（新模型 gpt-6-astra 的 formats 只在 0.50.0 目录里）。
pub fn resolve_model(id: &str) -> Value {
    let found = cached_model(id);
    if found.is_object() && !found.is_null() && found.get("id").is_some() {
        return found;
    }
    if refresh(true).is_ok() {
        return cached_model(id);
    }
    found
}

/// 该模型可用的协议列表；空列表表示"全部可用"（旧目录不带 formats）。
pub fn model_formats(model: &Value) -> Vec<String> {
    model["formats"].as_array().map(|list| {
        list.iter().filter_map(Value::as_str).map(str::to_string).collect()
    }).unwrap_or_default()
}

/// 选一个网关支持的协议：
/// 网关默认 format 是 `anthropic-messages`，alternates 里通常有 `openai-completions` 与 `openai-responses`。
/// 本插件的请求转换能力只覆盖 `openai-completions`（直通）与 `openai-responses`（经宿主协议转换）。
/// 因此：模型声明了 formats 且不含 openai-completions → 用 responses（若其声明允许），否则回退 chat。
pub fn protocol_for(model: &Value) -> &'static str {
    let formats = model_formats(model);
    if formats.is_empty() || formats.iter().any(|f| f == "openai-completions") {
        return "openai-completions";
    }
    if formats.iter().any(|f| f == "openai-responses") {
        return "openai-responses";
    }
    "openai-completions"
}

fn fetch() -> Result<Value> {
    // 必须用 /api/v1/gateway/config 的 models：
    // 实测 /ai/api/v1/models 返回的是**上游 ID**（quick-fast / quick-balanced），
    // 用它调 chat 会 400 invalid_request；只有 config 里的 ID（claude-haiku-5-5 等）可用。
    // 401 时 authed_call 会自动强刷 accessToken 重试一次。
    let (status, payload) = account::authed_call("GET", &upstream::url("/api/v1/gateway/config"), None)?;
    if !(200..300).contains(&status) {
        return Err(Error::http(status, format!("Bambao 模型目录获取失败：HTTP {status}")));
    }
    let entries = payload["models"].as_array().ok_or_else(|| Error::new("Bambao 模型目录缺少模型数组"))?;
    let models: Vec<Value> = entries.iter().filter_map(model).collect();
    if models.is_empty() { return Err(Error::new("Bambao 模型目录为空，已保留最后成功目录")); }
    Ok(json!({ "models": models, "meta": { "remote": true, "refreshed_at": sdk::now() } }))
}

pub fn refresh(force: bool) -> Result<Value> {
    if !force {
        let previous = cached()?;
        let refreshed_at = previous["meta"]["refreshed_at"].as_i64().unwrap_or(0);
        let age = sdk::now() - refreshed_at;
        if previous["meta"]["remote"] == true && previous["models"].is_array() && (0..7_200_000).contains(&age) {
            return Ok(json!({ "refreshed": false, "count": previous["models"].as_array().map(Vec::len).unwrap_or(0) }));
        }
    }
    let mut list = fetch()?;
    list["refreshed"] = json!(true);
    list["count"] = json!(list["models"].as_array().map(Vec::len).unwrap_or(0));
    Ok(list)
}
