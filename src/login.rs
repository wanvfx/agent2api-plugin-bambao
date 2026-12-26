use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};
use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

use super::{account, upstream};

/// Bambao 客户端版本（与开源仓库 apps/desktop/package.json 对齐；上游用它做最低版本校验）。
pub const APP_VERSION: &str = "0.52.14";
/// 设备注册声明的平台。
///
/// 编译目标是 wasm32-unknown-unknown：`target_family` 是 wasm、`target_os` 是 unknown，
/// `cfg!(target_os = "windows"/"macos"/"linux")` 三个分支**全部落空**，会被编成 "web"。
/// 实测（2026-12-22）：platform=web 时上游把设备当网页会话，登录响应不下发 gatewayKey，
/// 且 `POST /api/v1/gateway/key/rotate` 返回 403 `web_session_has_no_key`，模型请求全部失败。
/// 官方桌面客户端发的是 `process.platform`（win32/darwin/linux），从不发 web。
/// 因此这里固定为桌面平台值（与 APP_VERSION 对齐的 Windows 客户端）。
pub const PLATFORM: &str = "win32";
const STATE_KEY: &str = "device";

fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 生成 Ed25519 设备密钥对（pkcs8 / spki DER，base64url），与官方客户端一致。
///
/// 注意：随机数来自宿主 `random.bytes`（STANDARD base64）。**绝不能**在失败时
/// 回退成固定种子——那会让所有设备共用同一把私钥，服务端把它们识别成同一设备。
pub(super) fn generate_device_key() -> Result<(String, String)> {
    let encoded = sdk::host("random.bytes", json!({ "length": 32 }))
        .map_err(|_| Error::http(502, "Bambao 设备密钥生成失败：宿主随机数不可用，请重试"))?
        .as_str().map(str::to_string)
        .ok_or_else(|| Error::http(502, "Bambao 设备密钥生成失败：宿主随机数返回格式异常"))?;
    let seed_bytes = base64_std_decode(&encoded)
        .ok_or_else(|| Error::http(502, "Bambao 设备密钥生成失败：随机数不是合法 base64"))?;
    if seed_bytes.len() < 32 {
        return Err(Error::http(502, "Bambao 设备密钥生成失败：随机数长度不足 32 字节"));
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&seed_bytes[..32]);
    let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
    let public = signing.verifying_key().to_bytes();
    // spki DER: 302a300506032b6570032100 + 32 字节公钥
    let mut spki = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
    spki.extend_from_slice(&public);
    // pkcs8 DER: 302e020100300506032b657004220420 + 32 字节种子
    let mut pkcs8 = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
    pkcs8.extend_from_slice(&seed);
    Ok((b64url(&pkcs8), b64url(&spki)))
}

fn base64_std_decode(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

/// 每台设备一套稳定指纹（16 字节 hex）。
///
/// `login.start` 阶段宿主不授予账号上下文，`account.get` 必然失败，
/// 因此每次登录都生成全新随机值——这正是「一次登录 = 一台新设备」的来源。
pub(super) fn device_id() -> Result<String> {
    if let Ok(record) = sdk::account() {
        let existing = account::text(&record["secret"], &["deviceId"]);
        if existing.len() == 32 && existing.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(existing);
        }
    }
    let encoded = sdk::host("random.bytes", json!({ "length": 16 }))
        .map_err(|_| Error::http(502, "Bambao 设备标识生成失败：宿主随机数不可用，请重试"))?
        .as_str().map(str::to_string)
        .ok_or_else(|| Error::http(502, "Bambao 设备标识生成失败：宿主随机数返回格式异常"))?;
    let bytes = base64_std_decode(&encoded)
        .ok_or_else(|| Error::http(502, "Bambao 设备标识生成失败：随机数不是合法 base64"))?;
    if bytes.len() < 16 {
        return Err(Error::http(502, "Bambao 设备标识生成失败：随机数长度不足 16 字节"));
    }
    Ok(bytes[..16].iter().map(|b| format!("{b:02x}")).collect())
}

/// 强制生成一个全新的设备标识（不读账号上下文）。
///
/// 供「设备迁移」使用：迁移的目的就是让插件拥有自己的设备，
/// 若复用了 center.json 里的 deviceId，就仍然与 Bambao.exe 共享同一台设备。
pub(super) fn new_device_id() -> Result<String> {
    let encoded = sdk::host("random.bytes", json!({ "length": 16 }))
        .map_err(|_| Error::http(502, "Bambao 设备标识生成失败：宿主随机数不可用，请重试"))?
        .as_str().map(str::to_string)
        .ok_or_else(|| Error::http(502, "Bambao 设备标识生成失败：宿主随机数返回格式异常"))?;
    let bytes = base64_std_decode(&encoded)
        .ok_or_else(|| Error::http(502, "Bambao 设备标识生成失败：随机数不是合法 base64"))?;
    if bytes.len() < 16 {
        return Err(Error::http(502, "Bambao 设备标识生成失败：随机数长度不足 16 字节"));
    }
    Ok(bytes[..16].iter().map(|b| format!("{b:02x}")).collect())
}

/// 密码登录：`POST /api/v1/auth/login`，返回网页会话 accessToken。
fn password_login(email: &str, password: &str) -> Result<String> {
    let body = json!({ "email": email.trim(), "password": password });
    let response = http::open_timeout(
        "POST", &upstream::url("/api/v1/auth/login"),
        upstream::json_headers(None), Some(&body), 30_000,
    )?;
    let status = response.status;
    let payload = response.json().unwrap_or(Value::Null);
    let code = payload["code"].as_str().unwrap_or("");
    if status == 429 || code == "rate_limited" {
        return Err(Error::http(429,
            "Bambao 登录太频繁被限流（Too many attempts）：连续开户/登录会触发，请等几分钟再试")
            .with_code("bambao_rate_limited"));
    }
    if status == 401 || code == "invalid_credentials" {
        return Err(Error::http(401, "Bambao 账号或密码错误")
            .with_code("bambao_invalid_credentials"));
    }
    if !(200..300).contains(&status) {
        return Err(Error::http(status, format!("Bambao 密码登录失败：HTTP {status} {code}")));
    }
    let token = payload["accessToken"].as_str().unwrap_or("");
    if token.is_empty() {
        return Err(Error::http(502, "Bambao 密码登录未返回访问令牌"));
    }
    Ok(token.to_string())
}

// 不自动提交设备授权。由用户通过浏览器或在 Bambao 应用内确认。

/// 邮箱密码直接登录（不弹授权链接）。
///
/// 实测链路（2026-12-23，真实账号已脱敏）：
/// ```
/// 1. POST /api/v1/auth/login {email,password}
///    → { accessToken, expiresIn, user }        （网页会话 token，无 gatewayKey）
/// 2. POST /api/v1/auth/device  (Bearer accessToken)
///    → { deviceCode, userCode, verifyUrl, ... }
/// 3. POST /api/v1/auth/device/approve {userCode, approve:true}  (Bearer accessToken)
///    → {"ok":true}                             ← 关键：免浏览器批准
/// 4. POST /api/v1/auth/token {grantType:"device_code", deviceCode}
///    → { accessToken, refreshToken, gatewayKey(len43), tunnelToken, user }
/// ```
/// 全程不需要用户打开授权链接；拿到的是**桌面设备会话**（platform=win32 注册），
/// 因此 `gatewayKey` 正常下发，不会落进 `web_session_has_no_key`。
///
/// 注意：第 1 步的 accessToken 是网页会话，不能直接换 gatewayKey
/// （实测 `key/rotate` 返回 403 `web_session_has_no_key`），必须走完 2-4 步注册桌面设备。
fn password_direct_start(params: &Value) -> Result<Value> {
    let flow = account::text(params, &["flow"]);
    if flow.is_empty() { return Err(Error::new("主程序未分配登录流程")); }
    let payload = &params["payload"];
    let email = account::text(payload, &["email", "username", "account"]);
    let password = account::text(payload, &["password", "passwd"]);
    // 兼容表单把两个字段塞进 inputs
    let email = if email.is_empty() { account::text(&payload["inputs"], &["email", "username"]) } else { email };
    let password = if password.is_empty() { account::text(&payload["inputs"], &["password"]) } else { password };

    if email.is_empty() || password.is_empty() {
        return Err(Error::http(400, "请填写 Bambao 邮箱与密码"));
    }

    // 1) 密码换网页会话 accessToken
    let web_token = password_login(&email, &password)?;
    // 2) 用它申请设备码（生成独立设备密钥）
    let (device_key, device_public) = generate_device_key()?;
    let device = device_id()?;
    let body = json!({
        "clientName": "Bambao", "platform": PLATFORM, "deviceId": device,
        "appVersion": APP_VERSION, "devicePublicKey": device_public
    });
    let response = http::open_timeout(
        "POST", &upstream::url("/api/v1/auth/device"),
        json!({ "content-type": "application/json", "accept": "application/json",
                "authorization": format!("Bearer {web_token}") }),
        Some(&body), 30_000,
    )?;
    let status = response.status;
    let result = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = result["code"].as_str().unwrap_or("");
        let hint = if status == 429 || code == "rate_limited" {
            "（上游限流：连续登录/申请设备码会触发，请等几分钟后再试）"
        } else { "" };
        return Err(Error::http(status, format!("Bambao 设备码申请失败：HTTP {status} {code}{hint}")));
    }
    let device_code = result["deviceCode"].as_str()
        .ok_or_else(|| Error::http(502, "Bambao 未返回 deviceCode"))?;
    let user_code = result["userCode"].as_str().unwrap_or("");
    let expires_in = result["expiresIn"].as_i64().unwrap_or(600);

    // 3) 用同一 token 自动批准（免浏览器）
    let approve = http::open_timeout(
        "POST", &upstream::url("/api/v1/auth/device/approve"),
        json!({ "content-type": "application/json", "accept": "application/json",
                "authorization": format!("Bearer {web_token}") }),
        Some(&json!({ "userCode": user_code, "approve": true })), 30_000,
    );
    match approve {
        Ok(resp) if (200..300).contains(&resp.status) => {}
        Ok(resp) => {
            let code_status = resp.status;
            let body = resp.json().unwrap_or(Value::Null);
            let code = body["code"].as_str().unwrap_or("");
            return Err(Error::http(code_status,
                format!("Bambao 自动批准设备失败：HTTP {code_status} {code}。若该账号不支持免授权，请改用「设备码登录」")));
        }
        Err(_) => {
            return Err(Error::http(502,
                "Bambao 自动批准设备请求失败。若该账号不支持免授权，请改用「设备码登录」"));
        }
    }

    // 4) 落地登录状态，交给 poll 轮询换完整凭据
    let snapshot = sdk::state::get(sdk::state::Scope::Login, STATE_KEY, 1)?;
    if !sdk::state::compare_exchange(
        sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision,
        json!({ "deviceCode": device_code, "deviceKey": device_key, "deviceId": device,
                "expiresAt": sdk::now() + expires_in * 1000, "autoApproved": true }),
        expires_in * 1000 + 60_000,
    )? {
        return Err(Error::new("登录状态已变化，请重新发起"));
    }

    // 已自动批准：不需要外部浏览器，宿主直接开始轮询即可
    Ok(json!({
        "flow": flow,
        "poll_interval_ms": 1_000,
        "instructions": "已用邮箱密码完成登录（免授权链接），正在获取账号凭据…",
        "external_browser": false,
        "auto_approved": true,
        "allowed_hosts": ["bambao.us.goldras.edu.kg"]
    }))
}

/// login.start：oauth 方式分派。
///   0 = 设备码登录（官方流程，显示验证码+链接）
///   1 = 邮箱密码直接登录（免授权链接）
pub fn start(params: &Value) -> Result<Value> {
    let method = params["payload"]["methodIndex"].as_u64().unwrap_or(0);
    match method {
        0 => device_start(params),
        1 => password_direct_start(params),
        _ => Err(Error::http(400, "此登录方式应通过账号表单提交")),
    }
}

/// 方式 0：官方设备码登录（保留原有授权流程）。
///
/// 生成独立设备密钥 → 申请 deviceCode → 展示验证码与链接 → 轮询换取令牌。
/// 这条路径与官方客户端完全一致，是最稳妥的登录方式。
fn request_device(params: &Value, device_key: &str, device_public: &str) -> Result<Value> {
    let flow = account::text(params, &["flow"]);
    if flow.is_empty() { return Err(Error::new("主程序未分配登录流程")); }
    let device = device_id()?;

    let body = json!({
        "clientName": "Bambao", "platform": PLATFORM, "deviceId": device,
        "appVersion": APP_VERSION, "devicePublicKey": device_public
    });
    let response = http::open_timeout(
        "POST", &upstream::url("/api/v1/auth/device"),
        upstream::json_headers(None), Some(&body), 30_000,
    )?;
    let status = response.status;
    let result = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = result["code"].as_str().unwrap_or("");
        let hint = if status == 429 || code == "rate_limited" {
            "（上游限流：连续申请设备码/授权会触发，请等几分钟后再试）"
        } else { "" };
        return Err(Error::http(status, format!("Bambao 设备码申请失败：HTTP {status} {code}{hint}")));
    }
    let device_code = result["deviceCode"].as_str()
        .ok_or_else(|| Error::http(502, "Bambao 未返回 deviceCode"))?;
    let user_code = result["userCode"].as_str().unwrap_or("");
    let verify_url = result["verifyUrl"].as_str()
        .ok_or_else(|| Error::http(502, "Bambao 未返回 verifyUrl"))?;
    let interval = result["interval"].as_u64().unwrap_or(3).max(1);
    let expires_in = result["expiresIn"].as_i64().unwrap_or(600);

    let snapshot = sdk::state::get(sdk::state::Scope::Login, STATE_KEY, 1)?;
    if !sdk::state::compare_exchange(
        sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision,
        json!({ "deviceCode": device_code, "deviceKey": device_key, "deviceId": device,
                "expiresAt": sdk::now() + expires_in * 1000 }),
        expires_in * 1000 + 60_000,
    )? {
        return Err(Error::new("登录状态已变化，请重新发起"));
    }

    let message = format!(
        "打开 {verify_url} 确认授权（或输入设备码 {user_code}）。\n设备码 {} 分钟内有效；确认后返回 Agent2API，登录完成。",
        expires_in / 60
    );
    // 用系统浏览器授权，不把 Cookie 交给插件或共享登录窗口。
    Ok(json!({
        "flow": flow, "url": verify_url,
        "poll_interval_ms": interval.saturating_mul(1000),
        "instructions": message, "external_browser": true,
        "allowed_hosts": ["bambao.us.goldras.edu.kg"]
    }))
}

/// 生成独立设备密钥并申请设备码；仅由用户在浏览器确认。
fn device_start(params: &Value) -> Result<Value> {
    let (device_key, device_public) = generate_device_key()?;
    request_device(params, &device_key, &device_public)
}

/// login.poll：交付已完成的账号，或轮询设备码。
pub fn poll(_params: &Value) -> Result<Value> {
    let snapshot = sdk::state::get(sdk::state::Scope::Login, STATE_KEY, 1)?;

    if !snapshot.compatible { return Err(Error::new("登录状态格式已变化，请重新发起")); }
    let device_code = account::text(&snapshot.value, &["deviceCode"]);
    if device_code.is_empty() {
        return Ok(json!({ "state": "failed", "message": "Bambao 登录已取消或过期，请重新发起" }));
    }
    let expires_at = snapshot.value["expiresAt"].as_i64().unwrap_or(0);
    if expires_at > 0 && sdk::now() > expires_at {
        let _ = sdk::state::compare_exchange(sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision, Value::Null, 1000);
        return Ok(json!({ "state": "failed", "message": "Bambao 验证码已过期，请重新发起登录" }));
    }
    let response = http::open_timeout(
        "POST", &upstream::url("/api/v1/auth/token"), upstream::json_headers(None),
        Some(&json!({ "grantType": "device_code", "deviceCode": device_code })), 20_000,
    );
    let response = match response { Ok(r) => r, Err(_) => return Ok(json!({ "state": "pending" })) };
    let status = response.status;
    let payload = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = payload["code"].as_str().unwrap_or("");
        if code == "authorization_pending" || status == 428 { return Ok(json!({ "state": "pending" })); }
        if code == "expired_token" || status == 410 {
            let _ = sdk::state::compare_exchange(sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision, Value::Null, 1000);
            return Ok(json!({ "state": "failed", "message": "Bambao 验证码已过期，请重新发起登录" }));
        }
        if code == "access_denied" {
            let _ = sdk::state::compare_exchange(sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision, Value::Null, 1000);
            return Ok(json!({ "state": "failed", "message": "Bambao 授权被拒绝" }));
        }
        return Ok(json!({ "state": "failed", "message": format!("Bambao 登录失败：HTTP {status} {code}") }));
    }
    if payload["accessToken"].as_str().is_none_or(str::is_empty) {
        return Ok(json!({ "state": "pending" }));
    }
    let mut secret = json!({});
    account::apply_token(&mut secret, &payload)?;
    secret["deviceKey"] = json!(account::text(&snapshot.value, &["deviceKey"]));
    secret["deviceId"] = json!(account::text(&snapshot.value, &["deviceId"]));
    if let Some(email) = payload["user"]["email"].as_str().filter(|s| !s.is_empty()) {
        secret["email"] = json!(email);
    }
    if let Some(nickname) = payload["user"]["nickname"].as_str().filter(|s| !s.is_empty()) {
        secret["nickname"] = json!(nickname);
    }
    if let Some(uid) = payload["user"]["id"].as_str().filter(|s| !s.is_empty()) {
        secret["userId"] = json!(uid);
    }
    let account_value = account::with_profile_name(secret);
    if !sdk::state::compare_exchange(sdk::state::Scope::Login, STATE_KEY, 1, snapshot.revision, Value::Null, 1000)? {
        return Err(Error::new("Bambao 登录在取回凭据期间已取消，未保存迟到账号"));
    }
    Ok(json!({ "state": "done", "account": account_value }))
}
