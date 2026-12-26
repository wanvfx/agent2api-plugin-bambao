# Agent2API · Bambao 提供商插件

把 Bambao 桌面客户端接入 Agent2API，通过统一的本地网关使用模型对话、目录、积分和签到功能。

[正式发布包与校验值](https://github.com/wanvfx/agent2api-plugin-bambao/releases/latest) · [AGPL-3.0-only](LICENSE)

## 安装

1. 在 Agent2API 的「插件 → 更多操作 → 从文件安装」选择 Release 中的 `agent2api-wasm-bambao-0.1.9-wasm32-unknown-unknown.zip`。如果已安装 `0.1.1`–`0.1.8` 或更早的社区包，先卸载旧版并保留已有账号记录，再见下方说明重新登录。
2. 核对来源及安装弹窗中展示的权限、联网域名，再确认安装。未签名社区包需手动更新；本仓库不提供跨来源静默覆盖。
3. 在「添加账号」中选择 **Bambao**，使用自己喜欢的方式登录。

这是第三方非官方插件，`wasm.json` 中 `verified: false`，`origins` 仅列出 Bambao 网关域名 `https://bambao.us.goldras.edu.kg`。请将 ZIP 与本仓库发布页的 SHA-256 文件配对校验；发布页会提供安装 ZIP 和校验文件，并标注 `agent2api-plugin` Topic。

## 登录与本地数据

- **设备码**：插件申请设备码，由用户在浏览器中确认授权，再回报会话凭据。授权在原服务完成，不把提供商登录 Cookie 交给插件。
- **邮箱与密码**（实验入口）：例程先向原服务校验账号密码，再申请设备码并等待用户确认。是否已开通此入口取决于原服务，离线自测未覆盖实际登录。推荐使用设备码。
- **完整凭据 JSON**：导入自行取得的完整 JSON；插件在当前会话校验并保存续期、设备签名及网关凭据。逐字段表单不接收散装秘密。
- **内置模型**：0.1.1 参考 Bambao 0.52.13 的目录，默认 `Bambao-Free` 含 800,000 Token 上下文；新增 `claude-sonnet-5`，保留 `claude-sonnet-5-5`。远程目录仍由原服务提供，固定目录不代表实时可用性。
- **0.1.3 签名边界**：继续使用账号设备签名与独立会话标识，握手调用已验证的 `/api/v1/gateway/handshake`。请先完成设备授权，实际可用性取决于服务端是否接受该客户端身份。离线测试不代替真实握手验证。
- **0.1.5 兼容性**：插件编译成 WASM 不代表注册平台应是 `web`；面板编译的平台值固定为 `win32`，与 `0.52.14` 版本信息一起提交。版本策略入口查询上游 `/api/v1/client/version`，余额查询结果可包含 `update`。这些字段是兼容性诊断，不等于已自动切换网关 Key。
- **0.1.6 错误分类**：流式响应途中若上游返回 `permission_error`（模型试图调用未被授权的工具/技能），插件按 `permission_denied` / `bambao_permission_denied` 返回 403，并明确说明重试无效，不再包装成「网关瞬时故障（可稍后重试）」。对话、工具、图片与签名链路未改动。
- **0.1.7 账号显示名**：账号名优先取邮箱，其次昵称；若导入的凭据里没有名字，会从 `/api/v1/me` 补全。面板上不再一律显示「Bambao 账号」，手动改过的备注不会被覆盖。
- **0.1.8 邮箱密码直接登录**：邮箱密码登录不再要求打开授权链接。插件先用邮箱密码换取网页会话，再申请设备码、用同一会话自动批准，最后换取含 `gatewayKey` 的桌面设备凭据，全程不打开浏览器。若某账号不支持自动批准，插件会明确提示改用「设备码登录」。
- **0.1.9 续期冲突自愈**：Bambao 的 `refreshToken` 是后写获胜的单点状态，插件与 Bambao.exe 共用同一份 RT 时会互相顶掉。导入 `center.json` 时插件会先尝试迁移成自己独占的设备（新设备密钥 + 独立 RT）；若续期时检测到 `400 invalid_grant` 且设备仍是共享的，会自动重新迁移。迁移失败会降级继续用原 RT，并在账号信息里标记 `deviceOwner`（`plugin` / `shared`）与 `migrationError`。
- **从旧版迁移**：设备平台在注册时固化。`0.1.1`–`0.1.3` 注册了 `web` 会话，`0.1.4` 社区包也应视为待替换。`0.1.6` → `0.1.9` 不需要重新登录；从 `0.1.4` 或更早升级时，请用本版重新完成一次登录并添加账号，不要把仍缺网关 Key 的账号继续轮换重试。已有账号记录不要直接删除，如原服务显示账号受限应先核对账号状态。
- 凭据保存在用户本机的 Agent2API 宿主、按账户隔离。不使用真实凭据运行测试，也不把凭据写入 README。
- 账户详情只展示通用名称和是否具备相应凭据，不回显头像链接、邮箱、用户 ID 或令牌末尾。仓库和发布包不包含用户账户数据。

这些功能依赖原服务接口和当前主程序。离线 ABI 自检不等于线上真实账号验收。查询、签到等操作只针对用户授权接入的上游；使用前了解上游规则并遵循其条款。

## 本地构建与检查

需要 Rust、`wasm32-unknown-unknown` 目标和 Node.js。锁定版 Cargo 依赖可使用本地缓存进行离线构建：

```powershell
$env:RUSTFLAGS = '--remap-path-prefix=C:/Users/YourName=c:/cargo'
cargo build --locked --offline --target wasm32-unknown-unknown --release
node scripts/verify-abi.mjs
node scripts/verify-request.mjs  # 在离线宿主桩上检查请求构造，设置 WASM_PATH 指向待测文件
node scripts/verify-register.mjs # 设备注册与版本策略，使用局部合成响应，不请求真实服务
node scripts/build.mjs
```

PowerShell 示例中的重映射只是对创建资源的路径脱敏；未使用该参数时，编译器仍可能将本机目录写进二进制。在 CI 中使用干净构建机。`scripts/package.mjs` 仅删除 `name`、`producers` 与 `target_features` 自定义段，不改写任何核心指令；不同的压缩库可能产生不同的 Deflate 字节，校验请以当前上传的 Release 资产为准。

`verify-abi.mjs` 在离线 Node 宿主桩上检查 ABI、登录入口、匿名展示、错误分类与定时任务声明，不请求 Bambao 服务、不使用真实账户。构建脚本生成待发布的 ZIP 与同名 `.sha256` 文件。请在发布前另行检查 ZIP 内字节；脚本不会还原或掩盖已知密钥。

`.github/workflows/build.yml` 用于构建并验证。可在 GitHub Actions 下载 zip 压缩的单归档构件，或本地构建后手动上传为正式 Release；Actions artifact 不等同于 Release。
