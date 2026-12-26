use agent2api_wasm_sdk::{json, Error, Result, Value};

/// Bambao 云端中心地址（可被宿主代理转发；白名单见 wasm.json）
pub const CENTER: &str = "https://bambao.us.goldras.edu.kg";
/// 网关基础路径（OpenAI 兼容格式）
pub const GATEWAY_BASE: &str = "https://bambao.us.goldras.edu.kg/ai/api";

pub fn url(path: &str) -> String {
    format!("{CENTER}{path}")
}

pub fn gateway_url(path: &str) -> String {
    format!("{GATEWAY_BASE}{path}")
}

/// 查询上游对当前客户端版本的策略（`GET /api/v1/client/version?version=<APP_VERSION>`）。
///
/// 上游返回 `{ latest, minimum, downloadUrl, updateAvailable, mustUpdate }`。
/// `minimum` 是硬性最低版本：低于它 `mustUpdate` 为 true。当前实测 `minimum: null`（不强制），
/// 但接上这个探测后，若上游将来抬高 minimum，插件能提前知道而不是等某个请求 403。
/// 免鉴权（与官方客户端一致，未登录也能查）。
pub fn client_version() -> Result<Value> {
    let version = super::login::APP_VERSION;
    let response = agent2api_wasm_sdk::http::open_timeout(
        "GET",
        &url(&format!("/api/v1/client/version?version={version}")),
        json_headers(None),
        None,
        15_000,
    )?;
    let status = response.status;
    let payload = response.json().unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(Error::http(status, format!("Bambao 版本查询失败：HTTP {status}")));
    }
    Ok(json!({
        "current": version,
        "latest": payload["latest"].as_str().unwrap_or(""),
        "minimum": payload["minimum"].as_str().unwrap_or(""),
        "downloadUrl": payload["downloadUrl"].as_str().unwrap_or(""),
        "updateAvailable": payload["updateAvailable"].as_bool().unwrap_or(false),
        "mustUpdate": payload["mustUpdate"].as_bool().unwrap_or(false),
    }))
}

pub fn json_headers(token: Option<&str>) -> Value {
    let mut headers = json!({ "content-type": "application/json", "accept": "application/json" });
    if let Some(token) = token {
        headers["authorization"] = json!(format!("Bearer {token}"));
    }
    headers
}

/// 受控白名单校验：网关请求只能发往声明的中心域名，防止账号令牌被带到其它来源。
pub fn ensure_gateway(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|_| Error::http(400, "Bambao 网关地址无效"))?;
    let ok = parsed.scheme() == "https"
        && parsed.host_str() == Some("bambao.us.goldras.edu.kg")
        && parsed.username().is_empty()
        && parsed.password().is_none();
    if !ok {
        return Err(Error::http(400, "Bambao 网关仅支持官方中心域名")
            .with_code("bambao_gateway_invalid"));
    }
    Ok(())
}

/// 声明式登录方式（auth.methods）。
///
/// 重要：**不能**声明 `dynamicPrompts: true`。
/// 该字段会让面板去调用 `/api/plugins/scripts/prompts`（脚本插件专用接口），
/// 对 WASM 插件会返回「未知的脚本提供商」。这里的字段是静态的，不需要动态表单。
pub fn login_methods(locale: &str) -> Value {
    let _ = locale;
    json!({ "methods": [
        {
            "methodIndex": 0, "type": "oauth", "label": "设备码登录（推荐）",
            "prompts": [], "browserMode": "choice", "manualCallback": false,
            "instructions": "打开 Bambao 授权页面，用设备码确认登录。请先核对是当前要登录的账号，再确认授权。"
        },
        {
            "methodIndex": 1, "type": "oauth", "label": "邮箱密码登录（单次）",
            "prompts": [
                { "key": "email", "type": "text", "label": "Bambao 邮箱", "secret": false },
                { "key": "password", "type": "text", "label": "Bambao 密码", "secret": true }
            ],
            "browserMode": "none", "manualCallback": false,
            "instructions": "先输入账号凭据，再在浏览器单独确认设备授权。也可直接使用设备码登录或导入已有凭据。"
        },
        {
            "methodIndex": 2, "type": "api", "label": "粘贴登录凭据",
            "prompts": [],
            "instructions": "填入完整的 Bambao 凭据；插件在当前会话中校验并保存续期与设备签名材料，无浏览器账户写入。推荐使用设备码登录。"
        },
        {
            "methodIndex": 3, "type": "api", "label": "导入 center.json",
            "prompts": [
                { "key": "credentialJson", "type": "text", "label": "Bambao 完整凭据 JSON", "secret": true }
            ],
            "instructions": "粘贴 Bambao 完整凭据 JSON；插件读取所需的续期、网关联调与设备签名材料，个人资料不显示在账号列表。"
        }
    ] })
}
