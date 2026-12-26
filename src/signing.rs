use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::{account, upstream};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn b64url_decode(s: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s.trim()).map_err(|_| Error::new("Bambao 凭据不是合法 base64url"))
}

/// 从 JWT 的 payload 提取 sid。
pub fn session_id_from_jwt(token: &str) -> Option<String> {
    let part = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(part).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims["sid"].as_str().map(str::to_string)
}

/// Ed25519 设备签名：sign(pkcs8, "bambao-handshake/v1\n{sid}\n{ts}") → base64url。
/// 设备凭据是 PKCS#8 DER 的 base64url；Ed25519 种子取末尾 32 字节。
pub fn device_sig(pkcs8_b64url: &str, sid: &str, ts: i64) -> Result<String> {
    let der = b64url_decode(pkcs8_b64url)?;
    if der.len() < 32 {
        return Err(Error::new("Bambao device 私钥格式无效"));
    }
    let seed: [u8; 32] = der[der.len() - 32..].try_into().map_err(|_| Error::new("Bambao device 私钥种子长度无效"))?;
    let key = ed25519_dalek::SigningKey::from_bytes(&seed);
    let message = format!("bambao-handshake/v1\n{sid}\n{ts}");
    let sig = ed25519_dalek::Signer::sign(&key, message.as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

/// 请求签名：sig = HMAC-SHA256(base64url(signKey), "{ts}\n{METHOD}\n{path}") hex。
pub fn sign_request(sign_key_b64url: &str, method: &str, path: &str, ts: i64) -> Result<String> {
    let key = b64url_decode(sign_key_b64url)?;
    if key.is_empty() {
        return Err(Error::new("Bambao 签名密钥无效"));
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(|_| Error::new("Bambao 签名密钥无效"))?;
    mac.update(format!("{ts}\n{}\n{path}", method.to_uppercase()).as_bytes());
    Ok(hex(&mac.finalize().into_bytes()))
}

/// 握手缓存 key（会话级，TTL 短于 ticket 有效期）。
fn ticket_cache_key() -> String {
    "bambao:gateway:ticket".to_string()
}

/// 获取（或刷新）握手 ticket 与 signKey。返回 (ticket, signKey)。
pub fn ticket(access_token: &str) -> Result<(String, String)> {
    // 先尝试会话缓存
    let cache_key = ticket_cache_key();
    if let Ok(recent) = sdk::session_get(&cache_key) {
        let expires = recent["expiresAt"].as_i64().unwrap_or(0);
        if expires > sdk::now() {
            if let (Some(ticket), Some(sign_key)) = (recent["ticket"].as_str(), recent["signKey"].as_str()) {
                return Ok((ticket.to_string(), sign_key.to_string()));
            }
        }
    }

    let ts = sdk::now() / 1000;
    let mut body = json!({ "ts": ts });

    // 设备签名是**必需**的：实测无 deviceSig / 伪造 deviceSig / 错误 proof 一律 403 client_required。
    // 因此不能静默降级为「只发 proof」——那必然失败，且会掩盖真实原因。
    let record = sdk::account()?;
    let secret = &record["secret"];
    let device_key = account::text(secret, &["deviceKey"]);
    if device_key.is_empty() {
        return Err(Error::http(401, "Bambao 账号缺少设备密钥（deviceKey），请用「设备码登录」重新添加账号")
            .with_code("bambao_missing_device_key"));
    }
    let sid = session_id_from_jwt(access_token)
        .ok_or_else(|| Error::http(401, "Bambao 访问令牌缺少会话标识（sid），请重新登录")
            .with_code("bambao_missing_sid"))?;
    let sig = device_sig(&device_key, &sid, ts)
        .map_err(|e| Error::http(401, format!("Bambao 设备签名失败：{}，请用「设备码登录」重新添加账号", e.message))
            .with_code("bambao_device_sig_failed"))?;
    body["deviceSig"] = json!(sig);

    let response = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/gateway/handshake"),
        upstream::json_headers(Some(access_token)),
        Some(&body),
        30_000,
    )?;
    let status = response.status;
    let result = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = result["code"].as_str().unwrap_or("");
        let message = if code == "client_required" {
            "Bambao 握手被拒（client_required）：请核对账号授权，或重新登录后再试。".to_string()
        } else {
            format!("Bambao 握手失败：HTTP {status} {code}")
        };
        return Err(Error::http(status, message)
            .with_code(if code == "client_required" { "bambao_client_required" } else { "bambao_handshake_failed" }));
    }
    let ticket = result["ticket"].as_str().ok_or_else(|| Error::new("Bambao 握手未返回 ticket"))?;
    let sign_key = result["signKey"].as_str().ok_or_else(|| Error::new("Bambao 握手未返回 signKey"))?;
    let expires_in = result["expiresIn"].as_i64().unwrap_or(3600);
    // 对齐 0.50.0 客户端：renewAt = now + max(60, expiresIn - 600) 秒
    // （客户端在到期前 600 秒重新握手）。存储 TTL 设成与缓存有效期一致，
    // 避免固定 600 秒把还没过期的 ticket 提前丢掉、被频繁重握手。
    let ttl_ms = (expires_in - 600).max(60) * 1000;
    let _ = sdk::session_put(
        &cache_key,
        json!({ "ticket": ticket, "signKey": sign_key,
                "expiresAt": sdk::now() + ttl_ms }),
        ttl_ms,
    );
    Ok((ticket.to_string(), sign_key.to_string()))
}

/// 构造签名后的网关请求头（含 Bearer gatewayKey + x-bambao-* 签名头）。
///
/// `path` 必须与真正请求的 URL path **完全一致**，包含 query string：
/// 实测 `/v1/models?limit=1` 若签名时省略 `?limit=1` 会直接 403。
pub fn gateway_headers(gateway_key: &str, access_token: &str, method: &str, path: &str) -> Result<Value> {
    let (ticket, sign_key) = ticket(access_token)?;
    headers_with(&ticket, &sign_key, gateway_key, method, path)
}

fn headers_with(ticket: &str, sign_key: &str, gateway_key: &str, method: &str, path: &str) -> Result<Value> {
    let ts = sdk::now() / 1000;
    let sig = sign_request(sign_key, method, path, ts)?;
    Ok(json!({
        "content-type": "application/json",
        "accept": "application/json, text/event-stream",
        "authorization": format!("Bearer {gateway_key}"),
        "x-bambao-ticket": ticket,
        "x-bambao-ts": ts.to_string(),
        "x-bambao-sig": sig
    }))
}

/// 作废会话里的 ticket 缓存，强制下次重新握手（对应客户端 `ticket(true)`）。
pub fn invalidate_ticket() {
    let _ = sdk::session_remove(&ticket_cache_key());
}

/// 判断响应是否属于「ticket 过期 / 需要重新握手」——客户端据此强刷 ticket 后重发一次。
///
/// 0.50.0 起客户端对 **401 `ticket_expired` 或 403 `client_required`** 都强刷握手重试
/// （旧版只处理 401）。见 app.js `SigningProxy.handle`。
pub fn is_ticket_expired(status: u16, body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    if status == 401 {
        return text.contains("ticket_expired");
    }
    if status == 403 {
        return text.contains("client_required");
    }
    false
}
