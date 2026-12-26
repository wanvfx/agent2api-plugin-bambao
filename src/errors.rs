use agent2api_wasm_sdk::{json, Error, Value};

fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str().and_then(|raw| raw.parse().ok()))
}

pub fn status(body: &Value) -> Option<u16> {
    ["status", "error_code", "code"].iter().filter_map(|key| integer(&body[*key]))
        .chain([&body["error"], &body["detail"]].into_iter().flat_map(|value| {
            ["status", "code"].into_iter().filter_map(move |key| integer(&value[key]))
        }))
        .filter_map(|value| u16::try_from(value).ok()).find(|status| (400..600).contains(status))
}

pub fn business_error(body: &Value) -> bool {
    body.get("error").is_some_and(|value| !value.is_null() && value != false)
        || body.get("detail").is_some_and(|value| value.is_object()
            && (value.get("code").is_some() || value.get("error").is_some()))
        || ["error_code", "code"].iter().any(|key| integer(&body[*key])
            .is_some_and(|code| code != 0 && !(200..300).contains(&code)))
        || body["success"] == false
}

pub fn classify(status: u16, body: &Value) -> Value {
    let raw = body.to_string();
    let lower = raw.to_ascii_lowercase();
    let code = body["code"].as_str().unwrap_or("");
    let status = self::status(body).unwrap_or(status);

    let (kind, status, message) = if lower.contains("web_session_has_no_key") {
        // 设备是「网页会话」注册的（platform=web），上游不给网关密钥、key/rotate 也拒绝。
        // 这不是暂时故障，重试无用；必须改用桌面平台重新设备码登录。
        ("fatal", 403, "Bambao 设备会话被识别为网页会话，没有网关密钥（web_session_has_no_key）。请用「设备码登录」重新添加账号")
    } else if lower.contains("client_required") {
        // 实测：proof/deviceSig 不通过、ts 超出 ±120s 容差、query 未参与签名，都会返回
        // 403 client_required。这不是 token 过期，续期无法修复，必须重新登录或修正签名。
        ("fatal", 403, "Bambao 网关拒绝了客户端身份（client_required）：签名/设备密钥未通过，请用「设备码登录」重新添加账号")
    } else if lower.contains("account_banned") || code == "account_banned" {
        ("fatal", 403, "Bambao 账号已被封禁")
    } else if lower.contains("permission_error") {
        // 上游流内错误事件：`{"error":{"type":"permission_error","message":"Blocked 'load_skill' attempting
        // to load a skill outside 'client_tools'…"}}`。这是上游对「模型试图调用未被授权的工具/技能」的
        // 安全策略拦截，不是网络/账号问题——重试同样会被拦，不能报成「网关瞬时故障（可稍后重试）」。
        ("permission_denied", 403, "Bambao 上游安全策略拦截了本次请求：模型试图调用未被授权的工具/技能（permission_error）。这不是网络或账号问题，重试无效；请调整请求或工具集后重试")
    } else if lower.contains("content_filter") || lower.contains("content_policy") || lower.contains("safety") {
        ("content_blocked", 403, "Bambao 上游内容审核未通过")
    } else if lower.contains("insufficient_points") || code == "insufficient_points" {
        ("quota_limited", 429, "Bambao 积分不足，请先签到或兑换积分")
    } else if lower.contains("rate_limited") || code == "rate_limited" || status == 429
        || lower.contains("too many attempts") || lower.contains("too many requests") {
        ("quota_limited", 429, "Bambao 请求过于频繁或触发限流（连续开户/连续登录会触发，请稍后再试）")
    } else if lower.contains("gateway_unavailable") || code == "gateway_unavailable" {
        ("fatal", 502, "Bambao 网关暂不可用")
    } else if status == 502 || status == 503 || status == 504 {
        // 网关/上游瞬时故障：如实标 fatal 并说明可重试，避免被当成配额问题长期冷却账号
        ("fatal", status, "Bambao 网关瞬时故障（可稍后重试，非账号问题）")
    } else if lower.contains("model is not available") || lower.contains("invalid_request") {
        // 实测：模型 ID 只接受 config 里的目录 ID（如 claude-haiku-5-5），
        // 传上游 ID（quick-fast）或未知模型会 400 invalid_request。
        ("fatal", 400, "Bambao 模型不可用：请使用账号模型目录中的 ID（不是上游 quick-* 名称）")
    } else if status == 401
        || lower.contains("invalid_grant") || lower.contains("expired_token") || lower.contains("unauthorized") {
        ("token_expired", 401, "Bambao 登录凭证已失效，请重新导入登录态")
    } else {
        ("fatal", status.max(400), "Bambao 上游请求未成功")
    };
    let reset_at = body["reset_at"].as_i64().or_else(|| body["resetAt"].as_i64())
        .or_else(|| body["error"]["reset_at"].as_i64())
        .or_else(|| body["error"]["resetAt"].as_i64());
    let upstream_code = integer(&body["code"]).or_else(|| integer(&body["error"]["code"]));
    json!({ "kind": kind, "status": status, "message": message,
        "reset_at": reset_at, "upstream_code": upstream_code })
}

pub fn http_error(status: u16, body: &Value) -> Error {
    let class = classify(status, body);
    let code = match class["kind"].as_str() {
        Some("content_blocked") => "content_filter",
        Some("permission_denied") => "bambao_permission_denied",
        Some("token_expired") => "bambao_refresh_expired",
        Some("quota_limited") => "bambao_quota_limited",
        Some("fatal") if class["status"] == 403 => "bambao_banned",
        _ => "bambao_upstream",
    };
    // web_session_has_no_key 单独给一个码，别混进 bambao_banned（那是封号语义）。
    let code = if class["message"].as_str().is_some_and(|m| m.contains("web_session_has_no_key")) {
        "bambao_web_session_no_key"
    } else { code };
    let mut error = Error::http(class["status"].as_u64().unwrap_or(502) as u16,
        class["message"].as_str().unwrap_or("Bambao 上游错误"))
        .with_code(code).with_reset(class["reset_at"].as_i64());
    error.upstream_code = class["upstream_code"].as_i64();
    if code == "bambao_refresh_expired" { error.credential_scope = Some("access".to_string()); }
    error
}

pub fn error_event(error: &Error) -> Value {
    json!({ "error": { "message": error.message, "status": error.status.unwrap_or(502),
        "code": error.code, "upstream_code": error.upstream_code, "reset_at": error.reset_at,
        "credential_scope": error.credential_scope, "type": "upstream_error" } })
}
