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
        "default_models": models::default_models()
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
        "models.list" => models::cached(),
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
