// 离线加载 bambao.wasm，验证宿主元数据、账号展示、错误路径和 tables.list。
import { readFileSync } from "node:fs";

const WASM = process.env.WASM_PATH || "target/wasm32-unknown-unknown/release/agent2api_wasm_bambao.wasm";
const bytes = readFileSync(WASM);

// 宿主导入：agent2api.call / agent2api.read
let pending = null;
const imports = {
  agent2api: {
    call(ptr, len) {
      // 读取插件发出的 JSON 请求
      const mem = new Uint8Array(instance.exports.memory.buffer, ptr, len);
      const req = JSON.parse(Buffer.from(mem).toString("utf8"));
      const out = handleHost(req);
      const bytesOut = Buffer.from(JSON.stringify(out), "utf8");
      // 写入 host 侧缓冲，返回长度；插件随后用 read 取回
      pending = bytesOut;
      return bytesOut.length;
    },
    read(ptr, cap) {
      if (!pending) return 0;
      const n = Math.min(cap, pending.length);
      new Uint8Array(instance.exports.memory.buffer, ptr, n).set(pending.subarray(0, n));
      return n;
    },
  },
};

// 宿主模拟：只实现 clock.now / random.bytes / account.get，其余返回错误（用于验证错误路径）
function handleHost(req) {
  const { method, params } = req;
  if (method === "clock.now") return { result: Date.now() };
  if (method === "random.bytes") {
    const len = params?.length ?? 16;
    return { result: Buffer.alloc(len, 9).toString("base64") };
  }
  if (method === "account.get") {
    return { result: { id: "test", secret: {}, public: {}, usageQueryCall: true } };
  }
  return { error: { message: `host method not mocked: ${method}`, code: "unsupported" } };
}

const { instance } = await WebAssembly.instantiate(bytes, imports);

const abi = instance.exports.a2a_abi_version();
const limit = instance.exports.a2a_message_limit ? instance.exports.a2a_message_limit() : null;
console.log("ABI version:", abi, "| message limit:", limit, "| exports:", Object.keys(instance.exports).join(","));

function invoke(method, params = {}) {
  const payload = Buffer.from(JSON.stringify({ method, params }), "utf8");
  const ptr = instance.exports.a2a_alloc(payload.length);
  new Uint8Array(instance.exports.memory.buffer, ptr, payload.length).set(payload);
  const packed = instance.exports.a2a_call(ptr, payload.length);
  // 低 32 位指针，高 32 位长度
  const outPtr = Number(BigInt(packed) & 0xffffffffn);
  const outLen = Number(BigInt(packed) >> 32n);
  const out = Buffer.from(new Uint8Array(instance.exports.memory.buffer, outPtr, outLen)).toString("utf8");
  return JSON.parse(out);
}

let fail = 0;
const check = (name, cond, extra = "") => {
  console.log(`${cond ? "PASS" : "FAIL"}  ${name}${extra ? "  " + extra : ""}`);
  if (!cond) fail++;
};

// 1. init
const init = invoke("init");
const providers = init.result;
check("init 返回单元素提供商数组", Array.isArray(providers) && providers.length === 1);
const meta = providers?.[0];
check("provider id = bambao", meta?.id === "bambao", `id=${meta?.id}`);
check("capabilities.chat = true", meta?.capabilities?.chat === true);
check("capabilities.refresh = true", meta?.capabilities?.refresh === true);
check("capabilities.checkin = true", meta?.capabilities?.checkin === true);
check("default_models 非空", Array.isArray(meta?.default_models) && meta.default_models.length > 0, `${meta?.default_models?.length} 个`);

// 1.1 模型目录必须与 Bambao 服务端当前目录一致（2027-01-01 实测 9 个）。
//     服务端增删模型后要同步改 src/models.rs 的 default_models()，否则会：
//       · 残留已下线模型 → 用户选了必然调用失败（比缺失更危险）
//       · 缺少新增模型   → 用户想用却看不到
const EXPECT_MODELS = [
  "Bambao-Free",
  "claude-haiku-5-5",
  "claude-opus-5-5",
  "claude-sonnet-5-5",
  "deepseek-v4.1-flash-1017",
  "deepseek-v4.1-flash-1214",
  "glm-5.3-flash",
  "gpt-6.1-sol",
  "gpt-6.3-astra",
];
const FORBIDDEN_MODELS = ["claude-sonnet-5", "claude-sonnet-5-5-thinking"];
const gotIds = (meta?.default_models ?? []).map((m) => m.id);
check(
  `default_models 覆盖全部 ${EXPECT_MODELS.length} 个服务端模型`,
  EXPECT_MODELS.every((id) => gotIds.includes(id)),
  `缺: ${EXPECT_MODELS.filter((id) => !gotIds.includes(id)).join(",") || "无"}`,
);
check(
  "default_models 不含已下线模型",
  FORBIDDEN_MODELS.every((id) => !gotIds.includes(id)),
  `残留: ${FORBIDDEN_MODELS.filter((id) => gotIds.includes(id)).join(",") || "无"}`,
);
check("default_models 数量 = 9", gotIds.length === EXPECT_MODELS.length, `${gotIds.length} 个`);
// 每个模型都要有友好的 name（不能退化成 id）
const badNames = (meta?.default_models ?? []).filter((m) => !m.name || m.name === m.id);
check("default_models 都有友好显示名", badNames.length === 0, badNames.map((m) => m.id).join(","));

// 1.2 错误处理规则：不声明时宿主会用 global transient 规则把 502 当瞬时故障，
//     逐个账号重试 15 次、耗时 94 秒（2027-01-01 日志实测）。
const rules = meta?.error_rules ?? [];
check("声明了 error_rules", rules.length > 0, `${rules.length} 条`);
const ruleIds = rules.map((r) => r.id);
check("含上游拒绝访问规则", ruleIds.includes("bambao_upstream_forbidden"));
check("含上游认证失败规则", ruleIds.includes("bambao_upstream_auth_failed"));
check("含无可用账号规则", ruleIds.includes("bambao_no_healthy_account"));
check(
  "502 规则不重试不换账号（return_error）",
  rules.filter((r) => (r.statuses ?? []).includes(502)).every((r) => r.action === "return_error"),
  rules.filter((r) => (r.statuses ?? []).includes(502)).map((r) => `${r.id}=${r.action}`).join(","),
);
check(
  "503 无可用账号规则带冷却",
  rules.some((r) => r.id === "bambao_no_healthy_account" && r.cooldown === "fixed" && (r.fallbackSeconds ?? 0) > 0),
);
check("声明了 error_classifications", (meta?.error_classifications ?? []).length > 0);

// 2. ping / provider.info
check("ping", invoke("ping").result === true);
const info = invoke("provider.info");
check("provider.info 一致", info.result?.id === "bambao");

// 3. auth.methods —— 校验与宿主 Interaction 契约一致的字段
const methods = invoke("admin.action", { action: "auth.methods", payload: { locale: "zh-CN" } });
const list = methods.result?.methods ?? [];
check("auth.methods 有 4 种方式（已去掉批量）", list.length === 4, `got ${list.length}`);
check("不存在批量方式", !list.some((m) => /批量/.test(m.label || "")));
const oauth = list.filter((m) => m.type === "oauth");
check("两种 oauth 登录方式均须单独确认授权", oauth.length === 2 && oauth.every((m) => /浏览器|设备码/.test(m.instructions)));
const api = list.filter((m) => m.type === "api");
check("保留导入入口并停用不安全的逐字段粘贴", api.length === 2 && api.some((m) => m.label.includes("导入") && m.prompts.length === 1));
for (const m of [...api, ...oauth]) {
  const ok = m.prompts.every((p) => p.key && p.label && p.type && "secret" in p);
  check(`  prompts 字段合法 (${m.label})`, ok);
}

// 4. 未知方法
const unknown = invoke("nonexistent.method");
check("未知方法返回 unsupported", unknown.error?.code === "unsupported");

// 5. account.normalize：缺少凭据应报错，测试不接触线上令牌。
const bad = invoke("account.normalize", { source: { kind: "manual", payload: { inputs: {} } } });
check("缺 refreshToken 报错", /缺少续期凭据/.test(bad.error?.message ?? ""), bad.error?.message);

// 6. account.view / identity（纯函数，不发请求）
const view = invoke("account.view", { secret: { refreshToken: "r", accessToken: "abcdefgh", gatewayKey: "g", deviceKey: "d", userId: "u1", name: "测试" } });
const v = view.result ?? {};
check("account.view 不泄露 token", !JSON.stringify(v).includes("abcdefgh"));
check("account.view 不含 token 末位或用户标识", !("tokenTail" in v || "userId" in v));
// 显示名：secret 里有真实名字就用它（用户要求能区分账号、保留手动备注）。
// 之前这里硬编码 "Bambao 账号"，导致面板上所有账号同名、无法区分。
check("account.view 回显 secret 里的名字", view.result?.name === "测试", view.result?.name);
check("account.view 保留 token 能力标记", view.result?.hasAccessToken === true && view.result?.canRefresh === true);
const namedView = invoke("account.view", { secret: { accessToken: "sentinel-access", refreshToken: "sentinel-refresh", name: "tester001@example.com" } });
check("account.view 回显邮箱型名字", namedView.result?.name === "tester001@example.com", namedView.result?.name);
const privateView = invoke("account.view", { secret: { accessToken: "sentinel-access", refreshToken: "sentinel-refresh", name: "local-private-name", email: "local-private@example.invalid", nickname: "private-nickname" } });
const privateJson = JSON.stringify(privateView);
// 仍不得泄露 token / userId；name 是显示名，允许回显（用户需要区分账号）。
check("account.view 不泄露 token 或 userId", !/sentinel-access|sentinel-refresh|"userId"/.test(privateJson));
const ident = invoke("account.identity", { secret: { refreshToken: "r", accessToken: "a", userId: "u1" } });
check("account.identity 稳定", ident.result === "user-u1", `got ${ident.result}`);

// 7. models.list（宿主未实现 catalog.get 时应返回错误而非崩溃 —— 崩了就拿不到结构化 error）
const models = invoke("models.list");
const modelsOk = !!models.error || (models.result && typeof models.result === "object");
check("models.list 未崩溃且返回结构化结果", modelsOk, JSON.stringify(models).slice(0, 90));

// 8. classify 错误分类
const c401 = invoke("classify", { status: 401, body: { code: "unauthorized" } });
check("401 -> token_expired", c401.result?.kind === "token_expired", c401.result?.kind);
const c429 = invoke("classify", { status: 429, body: { code: "rate_limited" } });
check("429 -> quota_limited", c429.result?.kind === "quota_limited", c429.result?.kind);
const cBan = invoke("classify", { status: 403, body: { code: "account_banned" } });
check("封号 -> fatal", cBan.result?.kind === "fatal", cBan.result?.kind);
const cIns = invoke("classify", { status: 400, body: { code: "insufficient_points" } });
check("积分不足 -> quota_limited", cIns.result?.kind === "quota_limited", cIns.result?.kind);
// 流内 permission_error（上游安全策略拦截）不能被当成「瞬时故障可重试」
const permBody = { error: { code: "[redacted]", message: "Blocked 'load_skill' attempting to load a skill outside 'client_tools'.", param: null, type: "permission_error" } };
const cPerm = invoke("classify", { status: 200, body: permBody });
check("permission_error -> permission_denied", cPerm.result?.kind === "permission_denied", cPerm.result?.kind);
check("permission_error status=403", cPerm.result?.status === 403, String(cPerm.result?.status));
check("permission_error 消息不说可重试", !/可稍后重试|瞬时故障|可重试/.test(cPerm.result?.message || ""), cPerm.result?.message?.slice(0, 60));

// 9. tasks.list（签到任务）
const tasks = invoke("tasks.list");
check("tasks.list 含 checkin", tasks.result?.[0]?.id === "checkin");

// 10. 移除旧的固定证明接口。
check("未暴露旧版 proof 调试入口", invoke("debug.sig").error?.code === "unsupported");
check("未暴露自动批准设备接口", invoke("login.approve").error?.code === "unsupported");

console.log(fail === 0 ? `\n全部通过 (${list.length} 条检测)` : `\n${fail} 项失败`);
process.exit(fail === 0 ? 0 : 1);
