use agent2api_wasm_sdk::{json, Error, Result, Value};

use super::{account, upstream};

fn points_of(me: &Value) -> Option<i64> {
    me["points"]["balance"].as_i64()
        .or_else(|| me["points"].as_i64())
        .or_else(|| me["balance"].as_i64())
}

fn checkin_of(me: &Value) -> (bool, i64) {
    let today = me["checkin"]["today"].as_bool().unwrap_or(false);
    let streak = me["checkin"]["streak"].as_i64().unwrap_or(0);
    (today, streak)
}

fn shape(me: &Value) -> Value {
    let balance = points_of(me).unwrap_or(-1);
    let (today, streak) = checkin_of(me);
    let mut result = json!({
        "unit": "积分",
        "wallets": [
            { "type": "points", "displayName": "积分余额", "balance": balance, "remaining": if balance >= 0 { balance } else { 0 } }
        ],
        "subscription": { "status": "unknown" }
    });
    if balance >= 0 {
        result["available"] = json!(balance);
        result["subscription"] = json!({ "status": "active", "remainQuota": balance, "planName": "积分制" });
    }
    result["checkin"] = json!({ "today": today, "streak": streak });
    result
}

pub fn query() -> Result<Value> {
    let (status, me) = account::authed_call("GET", &upstream::url("/api/v1/me"), None)?;
    if !(200..300).contains(&status) {
        let code = me["code"].as_str().unwrap_or("");
        return Err(Error::http(status, format!("Bambao 余额查询失败：HTTP {status} {code}")));
    }
    let mut result = shape(&me);
    // 附带上游的客户端版本策略（免鉴权探测）。宿主不认识该字段会忽略；原始 usage JSON 里可见。
    // 用途：上游把 minimum 抬高时能提前发现，而不是等某次请求被拒。
    if let Ok(version) = upstream::client_version() {
        result["update"] = version;
    }
    Ok(result)
}

/// 每日签到：领取积分。查询状态不做副作用，只有显式 checkin.claim 才触发。
///
/// 上游对「今日已签到」返回 **409 `already_checked_in`**——这是幂等成功，
/// 不是失败，必须回 `outcome: "done"`，否则面板会显示「失败 1 个」。
pub fn checkin() -> Result<Value> {
    let (status, payload) = account::authed_call("POST", &upstream::url("/api/v1/checkin"), Some(&json!({})))?;
    let code = payload["code"].as_str().unwrap_or("");

    // 已签到：409 或业务码 already_checked_in 都算成功（幂等）
    if status == 409 || code == "already_checked_in" {
        return Ok(json!({
            "outcome": "done",
            "reward": 0,
            "message": "Bambao 今日已签到（无需重复领取）"
        }));
    }
    if !(200..300).contains(&status) {
        return Err(Error::http(status, format!("Bambao 签到失败：HTTP {status} {code}")));
    }
    let reward = payload["reward"].as_i64().unwrap_or(0);
    let streak = payload["streak"].as_i64().unwrap_or(0);
    let balance = payload["balance"].as_i64().unwrap_or(0);
    Ok(json!({ "outcome": "claimed", "reward": reward, "streak": streak, "balance": balance,
        "message": format!("签到成功：+{reward} 积分，连续 {streak} 天，余额 {balance}") }))
}
