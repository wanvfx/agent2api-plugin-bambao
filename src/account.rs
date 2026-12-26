use agent2api_wasm_sdk::{self as sdk, http, json, AccountLock, Error, Result, Value};

use super::upstream;

pub fn text(value: &Value, keys: &[&str]) -> String {
    keys.iter().find_map(|key| value[*key].as_str().map(str::trim).filter(|t| !t.is_empty()))
        .unwrap_or("").to_string()
}

fn number(value: &Value, keys: &[&str]) -> i64 {
    keys.iter().find_map(|key| value[*key].as_i64()
        .or_else(|| value[*key].as_str().and_then(|r| r.parse().ok())).filter(|n| *n > 0)).unwrap_or(0)
}

pub fn identity(secret: &Value) -> String {
    let saved = text(secret, &["accountIdentity"]);
    if !saved.is_empty() { return saved; }
    let uid = text(secret, &["userId", "user_id"]);
    if !uid.is_empty() { return format!("user-{uid}"); }
    let refresh = text(secret, &["refreshToken", "refresh_token"]);
    if refresh.is_empty() {
        String::new()
    } else {
        use sha2::{Digest, Sha256};
        format!("credential-{:x}", Sha256::digest(refresh.as_bytes()))
    }
}

pub fn expires(secret: &Value) -> i64 {
    number(secret, &["expiresAt", "accessExp"])
}

pub fn expiring_within(secret: &Value, min_lead_ms: i64) -> bool {
    let exp = expires(secret);
    // 0.50.0 客户端 `accessToken()` 的提前量是 60 秒（`accessExp - now > 6e4` 才复用）。
    // 之前这里取 5 分钟提前量，会让 accessToken 每 10 分钟就续期一次（有效期 15 分钟），
    // 频繁轮换一次性 refreshToken。对齐客户端：只提前 60 秒续期。
    let lead = 60_000_i64.max(min_lead_ms.max(0));
    !text(secret, &["refreshToken", "refresh_token"]).is_empty()
        && exp > 0 && exp.saturating_sub(lead) <= sdk::now()
}

pub fn expiring(secret: &Value) -> bool {
    expiring_within(secret, 0)
}

pub fn view(secret: &Value) -> Value {
    let access = text(secret, &["accessToken"]);
    let refreshable = !text(secret, &["refreshToken", "refresh_token"]).is_empty();
    // 显示名：secret 里存了什么就用什么（email 优先，其次 nickname）。
    // 之前这里硬编码成 "Bambao 账号"，导致 secret 里即使有真实名字，面板也全显示占位值，
    // 多个账号无法区分、用户改的备注也看不到。
    let display = text(secret, &["name"]);
    let mut result = json!({
        "name": if display.is_empty() { "Bambao 账号" } else { display.as_str() },
        "hasAccessToken": !access.is_empty(),
        "hasRefreshToken": refreshable,
        "canRefresh": refreshable,
        "hasDeviceKey": !text(secret, &["deviceKey"]).is_empty()
    });
    // 附带资料，便于面板展示/区分（宿主不认识会忽略）
    let nickname = text(secret, &["nickname"]);
    let email = text(secret, &["email"]);
    if !nickname.is_empty() { result["nickname"] = json!(nickname); }
    if !email.is_empty() { result["email"] = json!(email); }
    // 设备归属：plugin = 插件独占（与 Bambao.exe 各用各的 RT，互不干扰）；
    //           shared = 与 Bambao.exe 共用同一份 RT，两边自动续期会互相顶掉。
    // 同时给出可读文案，面板不需要理解枚举值就能判断。
    let owner = text(secret, &["deviceOwner"]);
    if !owner.is_empty() {
        result["deviceOwner"] = json!(owner);
        result["deviceExclusive"] = json!(owner == "plugin");
        result["deviceNote"] = json!(if owner == "plugin" {
            "插件独占设备（与 Bambao.exe 互不影响）"
        } else {
            "共享设备（与 Bambao.exe 共用凭据，可能互相顶掉；建议用邮箱密码登录重新添加）"
        });
    }
    if expires(secret) > 0 { result["expiresAt"] = json!(expires(secret)); }
    result
}

fn normalized_inner(mut secret: Value) -> Value {
    let id = identity(&secret);
    secret["accountIdentity"] = json!(id);
    if let Some(fields) = secret.as_object_mut() { fields.remove("deviceId"); fields.remove("device_id"); }
    json!({ "identity": id, "public": view(&secret), "secret": secret, "desktop": false })
}

/// 供 login 复用：把账号 secret 包装成 normalize 返回值。
pub fn normalized(secret: Value) -> Value {
    normalized_inner(secret)
}

/// 供 login.poll 复用：token 响应已含 `user`（设备码路径实测有），这里确保名字落地。
pub fn with_profile_name(mut secret: Value) -> Value {
    let nickname = text(&secret, &["nickname"]);
    let email = text(&secret, &["email"]);
    assign_name(&mut secret, &nickname, &email);
    normalized_inner(secret)
}

/// 从 `/api/v1/me` 补齐账号资料（user.nickname / user.email）。
///
/// 背景：`POST /api/v1/auth/token`（refresh_token 与 device_code）的响应**只有**
/// `accessToken/expiresIn/refreshToken`，不含 `user`、`gatewayKey`、`tunnelToken`。
/// 而账号显示名依赖 `user.nickname` / `user.email`，所以只靠 token 响应拿不到名字，
/// 会一律落到兜底值「Bambao 账号」，多个账号无法区分、用户改的备注也会被覆盖。
///
/// `/api/v1/me` 实测返回：
/// `{ "user": { id, email, nickname, avatar, status, createdAt }, "points": {...}, "checkin": {...} }`
/// —— 资料最全，用它补全。
///
/// 失败不致命：调用方拿到空资料时仍走原有兜底逻辑。
fn fetch_profile(access_token: &str) -> Option<(String, String)> {
    let response = http::open_timeout(
        "GET",
        &upstream::url("/api/v1/me"),
        upstream::json_headers(Some(access_token)),
        None,
        20_000,
    )
    .ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }
    let payload = response.json().ok()?;
    let user = &payload["user"];
    let nickname = text(user, &["nickname", "name"]);
    let email = text(user, &["email"]);
    if nickname.is_empty() && email.is_empty() { return None; }
    Some((nickname, email))
}

/// 把账号显示名写进 secret：优先 email（唯一可辨识），其次 nickname，最后保留已有值。
///
/// 关键：**不能无条件覆盖**。用户可能在面板手动改过备注，这里只在
/// 「当前没有可用名字」或「已有名字是兜底占位」时才补全，避免把用户改的备注冲掉。
fn assign_name(secret: &mut Value, nickname: &str, email: &str) {
    let current = text(secret, &["name"]);
    // 已是可用的真实名字（非空、非兜底占位）就不动它
    if !current.is_empty() && current != "Bambao 账号" {
        return;
    }
    let next = if !email.is_empty() { email } else if !nickname.is_empty() { nickname } else { "" };
    if !next.is_empty() {
        secret["name"] = json!(next);
    } else if current.is_empty() {
        secret["name"] = json!("Bambao 账号");
    }
}

/// 把「共享的 refreshToken」迁移成「插件独占的独立设备」。
///
/// 背景（2026-12-24 实测）：
/// Bambao 的 refreshToken 是**后写获胜**的单点状态 —— 同一份 RT 被多次续期时，
/// 每次都会签发新 RT，但只有**最后签发的那一个**有效，先签发的立即变 400 `invalid_grant`。
/// 因此当 Agent2API 与 Bambao.exe 共用同一份 RT（导入 center.json）时，两边自动续期会
/// 互相顶掉，表现为「有的账号正常、有的报 bambao_refresh_expired」。
///
/// 实测可行路径（无需账号密码）：
/// ```text
/// 1. POST /api/v1/auth/token   {grantType:"refresh_token", refreshToken}  → accessToken
/// 2. POST /api/v1/auth/device  (Bearer accessToken)                       → deviceCode + userCode
/// 3. POST /api/v1/auth/device/approve {userCode, approve:true}            → {"ok":true}
/// 4. POST /api/v1/auth/token   {grantType:"device_code", deviceCode}      → 独立 RT + gatewayKey
/// ```
/// 迁移后两条 RT 链完全独立（实测：新设备续期 200，原 RT 续期仍 200，互不影响）。
///
/// 失败不致命：返回 `Err` 由调用方决定降级（继续用原 RT，但标记为共享设备）。
fn migrate_to_own_device(shared_rt: &str) -> Result<Value> {
    // 1) 用共享 RT 换 accessToken（该 token 虽属设备会话，但实测可继续调 /auth/device）
    let exchange = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/auth/token"),
        upstream::json_headers(None),
        Some(&json!({ "grantType": "refresh_token", "refreshToken": shared_rt })),
        30_000,
    )?;
    let status = exchange.status;
    let payload = exchange.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = payload["code"].as_str().unwrap_or("");
        // RT 本身已失效：迁移无意义，交给调用方按「真过期」处理。
        // 注意：400 invalid_grant 的语义是「RT 已失效/已用」，**不等于**「被别的客户端占用」——
        // 上游对「真过期」和「被顶掉」返回完全相同的错误码，调用方不能据此断定原因。
        if code == "invalid_grant" || code == "expired_token" {
            return Err(Error::http(status,
                "Bambao 原凭据已失效（无效或已使用），无法用它迁移新设备")
                .with_code("bambao_refresh_expired"));
        }
        return Err(Error::http(status, format!("Bambao 迁移设备失败（换取会话）：HTTP {status} {code}")));
    }
    let access = text(&payload, &["accessToken", "access_token"]);
    if access.is_empty() {
        return Err(Error::http(502, "Bambao 迁移设备失败：未返回访问令牌"));
    }

    // 2) 用插件自己的 Ed25519 设备密钥申请设备码
    let (device_key, device_public) = super::login::generate_device_key()?;
    let device = super::login::new_device_id()?;
    let body = json!({
        "clientName": "Bambao", "platform": super::login::PLATFORM, "deviceId": device,
        "appVersion": super::login::APP_VERSION, "devicePublicKey": device_public
    });
    let resp = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/auth/device"),
        json!({ "content-type": "application/json", "accept": "application/json",
                "authorization": format!("Bearer {access}") }),
        Some(&body), 30_000,
    )?;
    let status = resp.status;
    let dev = resp.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = dev["code"].as_str().unwrap_or("");
        return Err(Error::http(status, format!("Bambao 迁移设备失败（注册设备）：HTTP {status} {code}")));
    }
    let device_code = text(&dev, &["deviceCode"]);
    let user_code = text(&dev, &["userCode"]);
    if device_code.is_empty() {
        return Err(Error::http(502, "Bambao 迁移设备失败：未返回 deviceCode"));
    }

    // 3) 自动批准（免浏览器）
    let ap = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/auth/device/approve"),
        json!({ "content-type": "application/json", "accept": "application/json",
                "authorization": format!("Bearer {access}") }),
        Some(&json!({ "userCode": user_code, "approve": true })), 30_000,
    )?;
    if !(200..300).contains(&ap.status) {
        let ap_status = ap.status;
        let body = ap.json().unwrap_or(Value::Null);
        let code = body["code"].as_str().unwrap_or("");
        return Err(Error::http(ap_status, format!("Bambao 迁移设备失败（批准）：HTTP {ap_status} {code}")));
    }

    // 4) 用 device_code 换完整凭据（含独立 RT 与 gatewayKey）
    let done = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/auth/token"),
        upstream::json_headers(None),
        Some(&json!({ "grantType": "device_code", "deviceCode": device_code })),
        30_000,
    )?;
    let status = done.status;
    let tokens = done.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = tokens["code"].as_str().unwrap_or("");
        return Err(Error::http(status, format!("Bambao 迁移设备失败（换凭据）：HTTP {status} {code}")));
    }

    let mut secret = json!({
        "deviceKey": device_key,
        "deviceId": device,
        "deviceOwner": "plugin",
        "migratedAt": sdk::now(),
    });
    apply_token(&mut secret, &tokens)?;
    if text(&secret, &["gatewayKey"]).is_empty() {
        // 个别情况下 device_code 响应不带 gatewayKey，用 access 兜底换一次
        if let Ok(key) = rotate_gateway_key(&text(&secret, &["accessToken"])) {
            secret["gatewayKey"] = json!(key);
        }
    }
    // 从 token 响应的 user 补资料
    if let Some(nickname) = tokens["user"]["nickname"].as_str().filter(|s| !s.is_empty()) {
        secret["nickname"] = json!(nickname);
    }
    if let Some(email) = tokens["user"]["email"].as_str().filter(|s| !s.is_empty()) {
        secret["email"] = json!(email);
    }
    Ok(secret)
}

/// 用 refreshToken 交换 accessToken，并把结果合并进 secret。
pub fn apply_token(secret: &mut Value, payload: &Value) -> Result<()> {
    let access = text(payload, &["accessToken", "access_token"]);
    if access.is_empty() {
        return Err(Error::http(502, "Bambao 续期未返回访问令牌"));
    }
    secret["accessToken"] = json!(access);
    let expires_in = number(payload, &["expiresIn", "expires_in"]);
    secret["expiresAt"] = json!(sdk::now() + if expires_in > 0 { expires_in } else { 900 } * 1000);
    let refresh = text(payload, &["refreshToken", "refresh_token"]);
    if !refresh.is_empty() { secret["refreshToken"] = json!(refresh); }
    let device = text(&payload["deviceKey"], &["privateKey", "private_key"]);
    if !device.is_empty() { secret["deviceKey"] = json!(device); }
    let gateway = text(payload, &["gatewayKey", "gateway_key"]);
    if !gateway.is_empty() { secret["gatewayKey"] = json!(gateway); }
    // 0.50.0 客户端 applyTokens 还会保留 tunnelToken（固定隧道用），一并接住。
    let tunnel = text(payload, &["tunnelToken", "tunnel_token"]);
    if !tunnel.is_empty() { secret["tunnelToken"] = json!(tunnel); }
    let uid = text(&payload["user"], &["id"]);
    if !uid.is_empty() { secret["userId"] = json!(uid); }
    let nickname = text(&payload["user"], &["nickname", "name"]);
    if !nickname.is_empty() { secret["nickname"] = json!(nickname); }
    let email = text(&payload["user"], &["email"]);
    if !email.is_empty() { secret["email"] = json!(email); }
    // 账号名优先用邮箱：这是这批账号唯一可辨识的标识（nickname 是自取短名，容易撞名）。
    // 所有登录路径（密码开户 / 设备码 / 凭据导入）都经过这里，所以在这里统一定名，
    // 不再依赖各路径自己记得设置。
    //
    // 注意：token 响应（refresh_token / device_code）实测**不含** `user` 字段，
    // 所以这里取到的 nickname/email 通常为空 —— 真正补全由调用方（normalize/refresh）
    // 通过 `fetch_profile()` 从 `/api/v1/me` 拿。`assign_name` 保证不覆盖已有真实名字。
    assign_name(secret, &nickname, &email);
    Ok(())
}

/// 账号首次入库：解析表单或 center.json。
pub fn normalize(params: &Value) -> Result<Value> {
    let source = &params["source"];
    let payload = match source["kind"].as_str() {
        Some("manual") => {
            let payload = &source["payload"];
            if payload["inputs"].is_object() { payload["inputs"].clone() } else { payload.clone() }
        }
        Some("file_text") => serde_json::from_str(source["content"].as_str().unwrap_or(""))
            .map_err(|_| Error::http(400, "Bambao 凭证文件不是合法 JSON"))?,
        _ => return Err(Error::http(400, "Bambao 请粘贴登录凭据或导入 center.json")),
    };
    // credentialJson 优先：整个 center.json 直接解析
    let payload = if payload["credentialJson"].as_str().is_some_and(|t| !t.trim().is_empty()) {
        serde_json::from_str(payload["credentialJson"].as_str().unwrap_or(""))
            .map_err(|_| Error::http(400, "Bambao 凭证 JSON 格式不正确"))?
    } else { payload };

    let refresh = text(&payload, &["refreshToken", "refresh_token"]);
    if refresh.is_empty() {
        return Err(Error::http(400, "缺少续期凭据，请导入完整 Bambao 凭据 JSON"));
    }

    // ── A 方案：导入时优先迁移为「插件独占设备」 ──────────────────────────
    // center.json 的 refreshToken 与 Bambao.exe 是同一份。共用会导致两边自动续期
    // 互相顶掉（Bambao RT 是后写获胜的单点状态，实测先签发的会变 400 invalid_grant）。
    // 这里先用它换一次会话，注册一台插件自己的设备，拿到独立 RT；失败则降级用原 RT。
    let mut migrated: Option<Value> = None;
    let mut migration_error = String::new();
    match migrate_to_own_device(&refresh) {
        Ok(secret) => {
            if !text(&secret, &["refreshToken"]).is_empty() {
                migrated = Some(secret);
            }
        }
        Err(err) => migration_error = err.message.clone(),
    }
    let migrated_ok = migrated.is_some();
    let mut next = match migrated {
        Some(secret) => secret,
        // 降级：迁移失败就用原 RT（保证账号仍可用），并标记为共享设备
        None => {
            let mut secret = exchange(&payload, &refresh)?;
            secret["deviceOwner"] = json!("shared");
            secret["migrationError"] = json!(migration_error);
            secret
        }
    };
    // 迁移成功时，凭据属于「插件独占的新设备」：不能被 center.json 里的旧设备材料覆盖，
    // 否则会出现「新 RT + 旧 deviceKey」的错配，握手会按旧设备身份签名而被拒。
    for (key, value) in payload.as_object().into_iter().flatten() {
        // 只跳过令牌类字段（一次性轮换，必须用刚换来的新值）。
        // 注意：**不能**跳过 name/nickname/email —— center.json 里的 `user.nickname`
        // 是账号唯一可辨识的显示名，跳过会导致所有账号都显示成「Bambao 账号」。
        if key == "refreshToken" || key == "accessToken" || key == "expiresAt"
            || matches!(key.as_str(), "deviceId" | "device_id" | "accountIdentity") { continue; }
        if !migrated_ok
            && matches!(key.as_str(), "deviceKey" | "gatewayKey" | "tunnelToken")
            && !value.is_null()
        {
            next[key] = value.clone();
        }
        if key == "deviceKey" && !migrated_ok {
            let material = text(&payload["deviceKey"], &["privateKey", "private_key"]);
            if !material.is_empty() { next["deviceKey"] = json!(material); }
        }
        if key == "userId" {
            if let Some(uid) = value.as_str().filter(|s| !s.is_empty()) { next["userId"] = json!(uid); }
            else if let Some(uid) = value.as_i64() { next["userId"] = json!(uid); }
        }
        // center.json 的 `user` 对象（含 nickname/email）直接接住
        if key == "user" && value.is_object() {
            let nickname = text(value, &["nickname", "name"]);
            let email = text(value, &["email"]);
            if !nickname.is_empty() { next["nickname"] = json!(nickname); }
            if !email.is_empty() { next["email"] = json!(email); }
            let uid = text(value, &["id"]);
            if !uid.is_empty() && text(&next, &["userId"]).is_empty() { next["userId"] = json!(uid); }
        }
        // 顶层 email/nickname（兼容旧格式 center.json）
        if key == "email" {
            if let Some(e) = value.as_str().filter(|s| !s.is_empty()) { next["email"] = json!(e); }
        }
        if key == "nickname" {
            if let Some(n) = value.as_str().filter(|s| !s.is_empty()) { next["nickname"] = json!(n); }
        }
    }
    // 资料补全：center.json 里没有名字时，从 /api/v1/me 取（实测 me.user 含 email + nickname）
    if text(&next, &["name"]).is_empty() || text(&next, &["name"]) == "Bambao 账号" {
        if let Some(access) = next["accessToken"].as_str().filter(|s| !s.is_empty()) {
            if let Some((nickname, email)) = fetch_profile(access) {
                if !nickname.is_empty() { next["nickname"] = json!(nickname); }
                if !email.is_empty() { next["email"] = json!(email); }
            }
        }
    }
    let nick = text(&next, &["nickname"]);
    let mail = text(&next, &["email"]);
    assign_name(&mut next, &nick, &mail);
    if text(&next, &["gatewayKey"]).is_empty() && !text(&next, &["accessToken"]).is_empty() {
        if let Ok(key) = rotate_gateway_key(&text(&next, &["accessToken"])) { next["gatewayKey"] = json!(key); }
    }
    if text(&next, &["deviceKey"]).is_empty() {
        return Err(Error::http(400, "缺少设备签名凭据，请导入完整 Bambao 凭据 JSON 或使用设备码登录"));
    }
    Ok(normalized(next))
}

/// refresh_token 交换（不写回，由调用方处理账号锁与写回）。
fn exchange(_secret: &Value, refresh_token: &str) -> Result<Value> {
    let response = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/auth/token"),
        upstream::json_headers(None),
        Some(&json!({ "grantType": "refresh_token", "refreshToken": refresh_token })),
        30_000,
    )?;
    let status = response.status;
    let payload = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let code = payload["code"].as_str().unwrap_or("");
        return Err(Error::http(status, if code == "invalid_grant" || code == "expired_token" {
            "Bambao Refresh Token 已失效或已被使用，请重新导入最新 center.json".to_string()
        } else {
            format!("Bambao 续期失败：HTTP {status} {code}")
        }).with_code("bambao_refresh_expired"));
    }
    let mut secret = json!({ "refreshToken": refresh_token });
    apply_token(&mut secret, &payload)?;
    Ok(secret)
}

fn rotate_gateway_key(access_token: &str) -> Result<String> {
    let response = http::open_timeout(
        "POST",
        &upstream::url("/api/v1/gateway/key/rotate"),
        upstream::json_headers(Some(access_token)),
        Some(&json!({})),
        30_000,
    )?;
    let status = response.status;
    let payload = response.json().unwrap_or(Value::Null);
    let key = text(&payload, &["gatewayKey", "key"]);
    if !key.is_empty() { return Ok(key); }
    // 明确区分「网页会话拿不到网关密钥」：这正是 platform=web 注册设备后的表现。
    // 若笼统返回 502，宿主会显示成「网关瞬时故障（可稍后重试，非账号问题）」，把人误导到错误方向。
    let reason = text(&payload["data"], &["reason"]);
    if status == 403 && (reason == "web_session_has_no_key" || payload.to_string().contains("web_session_has_no_key")) {
        return Err(Error::http(403,
            "Bambao 设备会话被识别为网页会话，没有网关密钥（web_session_has_no_key）。请确认插件版平台正确（platform=win32）后，用「设备码登录」重新添加账号")
            .with_code("bambao_web_session_no_key"));
    }
    Err(Error::http(status.max(400), format!("Bambao 未取得网关密钥：HTTP {status} {reason}")))
}

pub fn access(secret: &Value) -> Result<String> {
    let token = text(secret, &["accessToken", "access_token"]);
    if token.is_empty() { Err(Error::http(401, "Bambao 账号缺少访问令牌，请重新导入登录态")) } else { Ok(token) }
}

pub fn ensure() -> Result<String> {
    let record = sdk::account()?;
    if expiring(&record["secret"]) { refresh() } else { access(&record["secret"]) }
}

/// 供对话/签名使用的完整凭据：accessToken + gatewayKey。
pub fn gateway_credential() -> Result<(String, String)> {
    ensure()?;
    let record = sdk::account()?;
    let secret = &record["secret"];
    let access = access(secret)?;
    let gateway = text(secret, &["gatewayKey"]);
    if gateway.is_empty() {
        // 锁内补申请
        let _lock = AccountLock::acquire()?;
        let current = sdk::account()?;
        let gateway = text(&current["secret"], &["gatewayKey"]);
        if !gateway.is_empty() { return Ok((access, gateway)); }
        let gk = rotate_gateway_key(&access)?;
        let mut next = current["secret"].clone();
        next["gatewayKey"] = json!(gk);
        let _ = sdk::host("account.update", json!({ "expect": current["secret"], "secret": next, "public": view(&next) }))?;
        return Ok((access, gk));
    }
    Ok((access, gateway))
}

pub fn refresh() -> Result<String> {
    let before = sdk::account()?;
    let _lock = AccountLock::acquire()?;
    let current = sdk::account()?;
    if current["secret"] != before["secret"] { return access(&current["secret"]); }

    let refresh_token = text(&current["secret"], &["refreshToken", "refresh_token"]);
    if refresh_token.is_empty() { return Err(Error::http(401, "Bambao 没有续期令牌，请重新导入登录态")); }

    // ── B 方案：续期失败时判断原因并尝试恢复 ──────────────────────────────
    // 实测（2026-12-26）：上游对「RT 真过期」「RT 被别的客户端顶掉」「账号注销」
    // 一律返回 400 invalid_grant，**无法从错误码区分原因**。
    // 因此这里不再断言「被 Bambao.exe 占用」，只描述可确证的事实：
    //   · 当前凭据已失效（400 invalid_grant）
    //   · 且当前是共享设备（deviceOwner != plugin）时，尝试自动迁移
    let fresh = match exchange(&current["secret"], &refresh_token) {
        Ok(value) => value,
        Err(err) => {
            let is_expired_grant = err.status == Some(400);
            let is_shared = text(&current["secret"], &["deviceOwner"]) != "plugin";
            // 非 400（网络/5xx/其他业务码）→ 原样上抛，不猜原因
            if !is_expired_grant {
                return Err(err);
            }
            // 已是插件独占设备：说明这份 RT 确实过期了，直接提示重新登录，不再提「被占用」
            if !is_shared {
                return Err(Error::http(401,
                    "Bambao 凭据已过期（插件独占设备），请重新登录该账号")
                    .with_code("bambao_refresh_expired"));
            }
            // 共享设备 + 凭据失效：尝试迁移到插件独占设备
            match migrate_to_own_device(&refresh_token) {
                Ok(mut secret) => {
                    secret["deviceOwner"] = json!("plugin");
                    secret["recoveredAt"] = json!(sdk::now());
                    secret["accountIdentity"] = json!(identity(&current));
                    let result = sdk::host("account.update", json!({
                        "expect": current["secret"], "secret": secret, "public": view(&secret)
                    }))?;
                    if result["updated"] != true { return access(&sdk::account()?["secret"]); }
                    return access(&secret);
                }
                Err(migrate_err) => {
                    // 迁移失败：区分「原凭据已失效」与「其他迁移错误」，都不再武断归因
                    let expired = migrate_err.code.as_deref() == Some("bambao_refresh_expired");
                    let message = if expired {
                        "Bambao 原凭据已失效（无效或已使用），无法再续期或迁移。请用「邮箱密码登录」或「设备码登录」重新添加该账号，即可获得插件独占设备（与 Bambao.exe 各自独立、互不干扰）".to_string()
                    } else {
                        format!("Bambao 续期失败，自动迁移设备也未成功：{}。请用「邮箱密码登录」或「设备码登录」重新添加该账号", migrate_err.message)
                    };
                    return Err(Error::http(401, message).with_code("bambao_refresh_conflict"));
                }
            }
        }
    };
    let mut next = current["secret"].clone();
    // 合并续期状态。个人资料仅供宿主保存，不在公共视图展示。
    for key in ["accessToken", "expiresAt", "refreshToken", "gatewayKey", "tunnelToken", "nickname"] {
        if let Some(value) = fresh.get(key) { next[key] = value.clone(); }
    }
    // 资料补全：token 响应不含 `user`，续期后名字可能缺失。
    // 仅在「名字为空或是兜底占位」时补，用户手动改过的备注不会被覆盖。
    let name_now = text(&next, &["name"]);
    if name_now.is_empty() || name_now == "Bambao 账号" {
        if let Some(access) = next["accessToken"].as_str().filter(|s| !s.is_empty()) {
            if let Some((nickname, email)) = fetch_profile(access) {
                if !nickname.is_empty() { next["nickname"] = json!(nickname); }
                if !email.is_empty() { next["email"] = json!(email); }
            }
        }
        let nick = text(&next, &["nickname"]);
        let mail = text(&next, &["email"]);
        assign_name(&mut next, &nick, &mail);
    }
    next["accountIdentity"] = json!(identity(&current));
    let result = sdk::host("account.update", json!({ "expect": current["secret"], "secret": next, "public": view(&next) }))?;
    if result["updated"] != true { return access(&sdk::account()?["secret"]); }
    access(&next)
}

/// 强制刷新 accessToken（对应 0.50.0 客户端 `ticket(force)` 里把 `accessExp` 归零后重取）。
/// 用于 401 ticket_expired / 403 client_required 重试前，确保重试带的是新 accessToken。
pub fn force_refresh() -> Result<String> {
    refresh()
}

/// 带登录态的管理 API 调用：遇 401 `unauthorized` 时强刷 accessToken 重试一次
/// （对应 0.50.0 客户端 `authed()` 的 401 重试；避免 accessToken 被提前吊销时直接掉线）。
/// 返回 (status, body)，不把非 2xx 当错误——调用方按业务码决定怎么处理。
pub fn authed_call(method: &str, url: &str, body: Option<&Value>) -> Result<(u16, Value)> {
    let attempt = |access: &str| -> Result<(u16, Value)> {
        let response = http::open_timeout(
            method, url, json!({ "content-type": "application/json", "accept": "application/json", "authorization": format!("Bearer {access}") }),
            body, 30_000,
        )?;
        let status = response.status;
        let bytes = response.bytes(512 * 1024).unwrap_or_default();
        let payload = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, payload))
    };
    let access = ensure()?;
    let (status, payload) = attempt(&access)?;
    if status == 401 {
        let fresh = force_refresh()?;
        return attempt(&fresh);
    }
    Ok((status, payload))
}
