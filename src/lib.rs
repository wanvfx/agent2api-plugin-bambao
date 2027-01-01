mod account;
mod chat;
mod errors;
mod login;
mod models;
mod signing;
mod upstream;
mod usage;

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

sdk::export_provider!(handle);

fn metadata() -> Value {
    json!({
        "id": "bambao", "label": "Bambao", "order": 90,
        "capabilities": {
            "chat": true, "stateful": false, "refresh": true, "model_refresh": true,
            "usage": true, "checkin": true, "claims": false, "web_login": false,
            "refresh_uses_account": true, "supports_default_model": true,
            "anonymous_default_session": false, "env_credentials": false,
            "system_proxy_when_unset": false
        },
        "login_methods": [
            { "kind": "token", "label": "粘贴登录凭据", "placeholder": "refreshToken", "extra_fields": [] }
        ],
            "account_features": { "usage": true, "expiry": ["expiresAt"], "long_lived": true },
        "checkin": {
            "description": "Bambao 每日签到，领取积分（积分用于模型调用计费）",
            "daily": true, "modes": ["checkin"]
        },
        "default_models": models::default_models(),
        // ── 错误处理规则（覆盖宿主默认规则）────────────────────────────────
        // 不声明时走宿主内置的 global transient 规则：`retry_then_switch` +
        // `scope: model`，实测会把 Bambao 的 502 当成「瞬时故障」，
        // 逐个账号重试 15 次、耗时 94 秒后才发现是模型级故障（2027-01-01 日志）。
        //
        // 关键区分：Bambao 的 502/503 绝大多数是**模型级**（Bambao 到它自己的上游
        // 出问题），换账号无效。所以这里全部标 `return_error`，快速失败。
        "error_rules": [
            {
                "id": "bambao_upstream_forbidden",
                "name": "上游拒绝访问",
                "reason": "Bambao 到其上游的访问被拒绝，换账号无效",
                "kind": "unsupported",
                "statuses": [502],
                "action": "return_error",
                "cooldown": "none",
                "scope": "model"
            },
            {
                "id": "bambao_upstream_auth_failed",
                "name": "上游认证失败",
                "reason": "Bambao 到其上游的认证失败，账号侧无法修复",
                "kind": "auth",
                "statuses": [502],
                "action": "return_error",
                "cooldown": "none",
                "scope": "model"
            },
            {
                "id": "bambao_no_healthy_account",
                "name": "无可用上游账号",
                "reason": "Bambao 侧上游账号池耗尽，冷却 5 分钟后重试",
                "kind": "quota",
                "statuses": [503],
                "code": "no_healthy_account",
                "action": "return_error",
                "cooldown": "fixed",
                "fallbackSeconds": 300,
                "scope": "model"
            }
        ],
        "error_classifications": [
            { "kind": "unsupported", "statuses": [502], "hardStop": true },
            { "kind": "quota", "codes": ["no_healthy_account"], "hardStop": false }
        ]
    })
}

fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "ping" => Ok(json!(true)),
        "provider.info" => Ok(metadata()),
        "admin.action" if params["action"] == "auth.methods" => Ok(upstream::login_methods(
            params["payload"]["locale"].as_str().unwrap_or("zh-CN"))),
        "admin.action" if params["action"] == "quota.sources" => Ok(json!([])),
        "admin.action" if params["action"] == "version" => upstream::client_version(),
        "account.normalize" => account::normalize(&params),
        "account.view" => Ok(account::view(&params["secret"])),
        "account.identity" => Ok(json!(account::identity(&params["secret"]))),
        "token.ensure" => Ok(json!(account::ensure()?)),
        "token.refresh" => Ok(json!(account::refresh()?)),
        "token.expiring" => Ok(json!(account::expiring_within(
            &sdk::account()?["secret"],
            sdk::expiring_lead(&params, 0),
        ))),
        "login.start" => login::start(&params),
        "login.poll" => login::poll(&params),
        "login.cancel" => Ok(Value::Null),
        "models.list" => models::list(),
        "models.refresh" => models::refresh(params["force"].as_bool().unwrap_or(false)),
        "usage.query" => usage::query(),
        "checkin.claim" => usage::checkin(),
        "tasks.list" => Ok(json!([{
            "id": "checkin", "label": "Bambao 每日签到", "enabled": true,
            "times": ["09:00"], "utc_offset_minutes": 480, "checkin": true
        }])),
        "tasks.categories" => Ok(json!({ "checkin": "checkin" })),
        "tasks.run" if params["task"] == "checkin" => {
            let report = usage::checkin()?;
            Ok(json!({ "success": report["outcome"] == "claimed" || report["outcome"] == "done",
                "message": report["message"], "report": report }))
        }
        "conversation" => { chat::forward(params)?; Ok(Value::Null) }
        "classify" => Ok(errors::classify(params["status"].as_u64().unwrap_or(502) as u16, &params["body"])),
        "is_error_response" => Ok(json!(params["status"].as_u64().unwrap_or(502) >= 400
            || errors::business_error(&params["body"]))),
        "error.policy" => Ok(json!({ "stop": false })),
        "retry.decision" => Ok(json!({ "action": "default" })),
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        _ => Err(Error::unsupported()),
    }
}
