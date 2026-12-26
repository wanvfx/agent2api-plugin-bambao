// Offline host boundary: intercept, never connect to a provider or use a real credential.
import { readFileSync } from 'node:fs';

if (!process.env.WASM_PATH) throw new Error('请通过 WASM_PATH 指向待测 WASM');
const bytes = readFileSync(process.env.WASM_PATH);
const text = new TextDecoder();
const instance = (await WebAssembly.instantiate(bytes, { agent2api: {
  call(ptr, len) {
    const request = JSON.parse(text.decode(new Uint8Array(memory.buffer, ptr, len)));
    let result;
    if (request.method === 'clock.now') result = 1890000000000;
    else if (request.method === 'random.bytes') {
      const length = request.params?.length ?? request.params?.len;
      if (!Number.isInteger(length) || length <= 0 || length > 1024) throw new Error('Unexpected random request field layout');
      const generated = Buffer.alloc(length);
      for (let i = 0; i < generated.length; i++) generated[i] = (i * 17 + 9) & 255;
      result = generated.toString('base64');
    }
    else if (request.method === 'account.identity') result = 'offline-account';
    else if (request.method === 'account.get') result = account ?? { id: 'offline-account', secret: storedSecret(), public: {} };
    else if (request.method === 'catalog.get') result = remoteCatalog;
    else if (request.method === 'state.get') result = { compatible: true, schema: 1, revision: 0, value: loginRecord };
    else if (request.method === 'state.compare_exchange') {
      if (request.params.revision !== 0) throw new Error('Unexpected offline login revision');
      result = { updated: true };
      loginRecord = request.params.value;
    }
    else if (request.method === 'state.put') result = true;
    else if (request.method === 'stream.head') result = true;
    else if (request.method === 'stream.bytes') result = true;
    else if (request.method === 'stream.chunk') result = true;
    else if (request.method === 'session.put') result = true;
    else if (request.method === 'session.get') result = null;
    else if (request.method === 'session.remove') result = true;
    else if (request.method === 'lock.acquire') result = 'offline-lock-fixture';
    else if (request.method === 'lock.release') result = true;
    else if (request.method === 'account.update') result = {updated:true};
    else if (request.method === 'http.open') {
      requests.push(request.params);
      const local = hostFor(request.params);
      const id = `offline-${++openSeq}`;
      if (local) {
        responses.set(id,{chunks:local.body.map(bytes=>Buffer.from(bytes)), i:0});
        result = {status:local.status,headers:local.headers,id};
      } else {
        const j = new TextEncoder().encode(JSON.stringify(responseFor(request.params, responseMode)));
        responses.set(id,{chunks:[Buffer.from(j)], i:0});
        result = { status: 200, headers: { 'content-type': 'application/json' }, id };
      }
    } else if (request.method === 'http.read') {
      // 按 open 返回的 id 取响应，避免未读/并发响应串台。
      const slot = responses.get(request.params?.id);
      result = slot && slot.i < slot.chunks.length
        ? {done:false, data: slot.chunks[slot.i++].toString('base64')}
        : { done: true };
    } else if (request.method === 'http.close') { responses.delete(request.params?.id); result = true; }
    else throw new Error(`Unexpected host call: ${request.method}`);
    pending = Buffer.from(JSON.stringify({ result }), 'utf8');
    return pending.length;
  },
  read(ptr, cap) {
    const n = Math.min(cap, pending.length);
    new Uint8Array(memory.buffer, ptr, n).set(pending.subarray(0, n));
    return n;
  },
} })).instance;
const memory = instance.exports.memory;
let pending = Buffer.alloc(0), responseMode = 'legacy', openSeq = 0;
const requests = [], responses = new Map();
let account = null;
let loginRecord = null;
let remoteCatalog = null;
let hostFor = () => null;
const storedSecret = () => ({ accessToken: tokens.accessToken, refreshToken: tokens.refreshToken, gatewayKey: tokens.gatewayKey, deviceKey: tokens.deviceKey, expiresAt: tokens.expiresAt });
const tokens = {
  accessToken: 'synthetic-access.' + Buffer.from(JSON.stringify({ sid: 'offline-session' })).toString('base64url') + '.synthetic-signature',
  refreshToken: 'synthetic-refresh',
  gatewayKey: 'synthetic-gateway',
  deviceKey: 'AAAA',
  userId: 'offline-account',
  expiresAt: 1999999999999,
};
function responseFor(req, mode = 'private') {
  if (req.url.endsWith('/auth/device')) return { userCode: 'TEST-CODE', verifyUrl: 'https://bambao.us.goldras.edu.kg/device', deviceCode: 'offline-code', interval: 3, expiresIn: 600 };
  if (req.url.endsWith('/auth/login')) return { accessToken: 'offline-web-session-token', expiresIn: 900, user: { id: 'offline-account', email: 'offline@example.invalid', nickname: 'Offline' } };
  if (req.url.endsWith('/auth/device/approve')) return { ok: true };
  if (req.url.endsWith('/auth/token')) {
    const body = req.body ? JSON.parse(Buffer.from(req.body, 'base64').toString('utf8')) : {};
    if (body.grantType === 'refresh_token') return {...tokens, refreshToken: 'rotated-offline-refresh'};
    return tokens;
  }
  if (req.url.includes('/client/version')) return { latest: '99.1.0', minimum: '0.50.0', downloadUrl: 'https://bambao.us.goldras.edu.kg/download', updateAvailable: true, mustUpdate: false };
  if (req.url.endsWith('/gateway/config')) return { models: [{ id: 'claude-sonnet-5', name: 'Claude Sonnet 5', contextWindow: 1000000, maxTokens: 64000 }] };
  if (req.url.endsWith('/api/v1/gateway/handshake')) return { ticket: 'offline-ticket', signKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA', expiresIn: 3600 };
  return { id: 'claude-sonnet-5', choices: [{ message: { role: 'assistant', content: 'offline fixture' }, finish_reason: 'stop' }], usage: {prompt_tokens:1,completion_tokens:1,total_tokens:2} };
}
function invoke(method, params = {}) {
  const input = Buffer.from(JSON.stringify({ method, params }));
  const ptr = instance.exports.a2a_alloc(input.length);
  new Uint8Array(memory.buffer, ptr, input.length).set(input);
  const packed = instance.exports.a2a_call(ptr, input.length);
  const output = Buffer.from(new Uint8Array(memory.buffer, Number(packed & 0xffffffffn), Number(packed >> 32n)));
  const result = JSON.parse(text.decode(output));
  if (result.error) throw new Error(`${method}: ${JSON.stringify(result.error)}`);
  return result;
}
const assert = (name, value) => { if (!value) throw new Error('FAIL ' + name); console.info('PASS', name); };
const deviceStart = invoke('login.start', { payload: { methodIndex: 0 }, flow: 'fixture' });
const registration = requests.find(r => r.url.endsWith('/auth/device'));
const reg = registration.body ? JSON.parse(Buffer.from(registration.body, 'base64').toString('utf8')) : {};
assert('incoming device registration is declared desktop win32', reg.appVersion === '0.52.14' && reg.platform === 'win32');
assert('device code opens browser authorization, not an auto-approve call', deviceStart.result.external_browser === true && !requests.some(r => r.url.includes('/device/approve')));
// Mock the provider's responses in this test only; no authorisation occurs on a real server.
requests.splice(0);
const poll = invoke('login.poll');
assert('device-code exchange returns the account', !!poll.result.account?.secret);
account = poll.result.account; // all secrets here are explicitly synthetic test strings
// 0.1.8：邮箱密码直接登录必须走「密码换网页会话 → 申请设备码 → 自动批准」，且不打开浏览器。
requests.splice(0); responses.clear();
account = null;
const direct = invoke('login.start', { payload: { methodIndex: 1, email: 'offline@example.invalid', password: 'offline-password' }, flow: 'fixture' });
const directUrls = requests.map(r => r.url);
const loginReq = requests.find(r => r.url.endsWith('/auth/login'));
const deviceReq = requests.find(r => r.url.endsWith('/auth/device'));
const approveReq = requests.find(r => r.url.endsWith('/auth/device/approve'));
const loginBody = loginReq?.body ? JSON.parse(Buffer.from(loginReq.body, 'base64').toString('utf8')) : {};
const deviceBody = deviceReq?.body ? JSON.parse(Buffer.from(deviceReq.body, 'base64').toString('utf8')) : {};
const approveBody = approveReq?.body ? JSON.parse(Buffer.from(approveReq.body, 'base64').toString('utf8')) : {};
assert('password login exchanges credentials for a web-session token', loginBody.email === 'offline@example.invalid' && loginBody.password === 'offline-password' && !loginReq?.headers?.authorization);
assert('device registration after password login still declares win32', deviceBody.platform === 'win32' && deviceBody.appVersion === '0.52.14' && deviceReq?.headers?.authorization === 'Bearer offline-web-session-token');
assert('device approval is explicit and uses the same web session', approveReq?.headers?.authorization === 'Bearer offline-web-session-token' && approveBody.userCode === 'TEST-CODE' && approveBody.approve === true);
assert('password login never opens an external browser and reports auto approval', direct.result?.external_browser === false && direct.result?.auto_approved === true);
assert('password login calls login, device and approve in order', directUrls.indexOf('https://bambao.us.goldras.edu.kg/api/v1/auth/login') < directUrls.indexOf('https://bambao.us.goldras.edu.kg/api/v1/auth/device') && directUrls.indexOf('https://bambao.us.goldras.edu.kg/api/v1/auth/device') < directUrls.indexOf('https://bambao.us.goldras.edu.kg/api/v1/auth/device/approve'));
requests.splice(0); responses.clear();
account = poll.result.account;
const catalog = invoke('models.refresh', { force: true }).result;
remoteCatalog = catalog;
assert('remote catalog refresh is available', remoteCatalog.models?.[0]?.id === 'claude-sonnet-5');
console.info('Offline catalog assertions:', catalog.models?.length === 1, catalog.count === 1, catalog.refreshed === true);
if (invoke('ping').result !== true) throw new Error('Provider ping failed');
responseMode = 'legacy';
requests.splice(0); responses.clear();
invoke('conversation', { body: { model: 'claude-sonnet-5', messages: [{ role: 'user', content: 'local fixture' }] } });
const request = requests.find(r => r.url.endsWith('/chat/completions'));
const body = request?.body ? JSON.parse(Buffer.from(request.body, 'base64').toString('utf8')) : {};
const handshake = requests.find(r => r.url.endsWith('/api/v1/gateway/handshake'));
const data = handshake?.body ? JSON.parse(Buffer.from(handshake.body, 'base64').toString('utf8')) : {};
assert('offline handshake uses repaired official endpoint and omits shared proof', !!handshake && !('proof' in data));
assert('invalid prior /local endpoint is never requested', !requests.some(r => r.url.endsWith('/gateway/handshake/local')));
assert('chat is dispatched through the SDK HTTP boundary', !!request);
assert('chat uses the negotiated model and streams', body.model === 'claude-sonnet-5' && body.stream === true);
const credPayload = { refreshToken: tokens.refreshToken, deviceKey: { privateKey: 'distinct-offline-device-material' }, gatewayKey: 'synthetic-gateway', tunnelToken: 'synthetic-tunnel', deviceId: 'host-only-device-id', email: 'not-for-public-view@example.invalid' };
// -- import only uses the isolated http.open mock, never the network.
account = null;
const imported = invoke('account.normalize', { source: { kind: 'file_text', content: JSON.stringify(credPayload) } });
const importCalls = requests.map(r => r.url.replace('https://bambao.us.goldras.edu.kg', ''));
assert('JSON import migrates the shared refresh token to a plugin-owned device',
  imported.result?.secret?.deviceOwner === 'plugin'
  && imported.result?.secret?.deviceKey !== 'distinct-offline-device-material'
  && !!imported.result?.secret?.deviceKey
  && !!imported.result?.secret?.refreshToken
  && !!imported.result?.secret?.gatewayKey);
assert('migration registers a new device and approves it without a browser',
  importCalls.includes('/api/v1/auth/device') && importCalls.includes('/api/v1/auth/device/approve')
  && importCalls.indexOf('/api/v1/auth/device') < importCalls.indexOf('/api/v1/auth/device/approve'));
assert('imported account shows a name and hides token/device identifiers', !!imported.result?.public?.name && !('deviceId' in imported.result.secret) && !('accessToken' in imported.result.public) && !('refreshToken' in imported.result.public));
requests.splice(0);responses.clear();
account = {id:'offline-account',secret:storedSecret(),public:{}};
requests.splice(0);
const usage = invoke('usage.query').result;
const versionReq = requests.find(r=>r.url.includes('/api/v1/client/version?'));
assert('version policy uses the public SDK GET and APP_VERSION without credentials', versionReq?.url === 'https://bambao.us.goldras.edu.kg/api/v1/client/version?version=0.52.14' && !versionReq?.body && !versionReq?.headers?.authorization);
assert('usage response includes the upstream version policy diagnostic', usage?.update?.current === '0.52.14' && usage?.update?.minimum === '0.50.0' && usage?.update?.mustUpdate === false && usage?.update?.updateAvailable === true);
requests.splice(0);responses.clear();
const policy = invoke('admin.action', {action:'version'}).result;
assert('admin.action version returns latest/minimum/downloadUrl and booleans', policy?.latest === '99.1.0' && policy?.downloadUrl === 'https://bambao.us.goldras.edu.kg/download' && policy?.mustUpdate === false);
const noGateway = invoke('classify', {status:403, body:{code:'forbidden',data:{reason:'web_session_has_no_key'}}}).result;
assert('web session key refusal is classified as web_session_has_no_key, not banned', noGateway?.kind === 'fatal' && noGateway?.status === 403 && noGateway?.message?.includes('web_session_has_no_key'));
// Missing a gateway key during JSON import is an account configuration/validation error;
// the scope-specific classifier is exercised above. For a new account's successful rotation,
// validate both saving the returned key and leaving the profile's public view non-identifying.
const relateRotateReply = () => ({status:200,headers:{'content-type':'application/json'},body:[JSON.stringify({gatewayKey:'synthetic-rotated-gateway'})]});
// 迁移失败（设备注册 404）时必须降级：继续用原 RT，并补换 gatewayKey。
hostFor = (r) => {
  if (r.url.endsWith('/gateway/key/rotate')) return relateRotateReply();
  if (r.url.endsWith('/api/v1/auth/device')) return {status:404,headers:{'content-type':'application/json'},body:[JSON.stringify({code:'not_found'})]};
  return null;
};
const rotateOK = invoke('account.normalize', {source:{kind:'file_text',content:JSON.stringify({...credPayload,gatewayKey:'',tunnelToken:''})}});
assert('failed migration degrades to the shared token and still obtains a gateway key',
  rotateOK.result?.secret?.deviceOwner === 'shared'
  && !!rotateOK.result?.secret?.migrationError
  && rotateOK.result?.secret?.gatewayKey === 'synthetic-rotated-gateway');
// 0.1.7+ 显示名允许回显（用户要能区分账号），但仍不得暴露 token、userId 或 token 末位。
assert('import response keeps tokens and identifiers out of the public view',
  !!rotateOK.result?.public?.name && !rotateOK.result?.public?.userId && !rotateOK.result?.public?.tokenTail
  && !JSON.stringify(rotateOK.result?.public).includes(rotateOK.result?.secret?.accessToken));
// 0.1.9 B 方案：共享设备被顶掉（400 invalid_grant）时自动迁移为插件独占设备。
let rtConflictOnce = true, rtConflictUsed = false;
hostFor = (r) => {
  if (r.url.endsWith('/gateway/key/rotate')) return relateRotateReply();
  if (rtConflictOnce && !rtConflictUsed && r.url.endsWith('/auth/token')) {
    const b = r.body ? JSON.parse(Buffer.from(r.body, 'base64').toString('utf8')) : {};
    if (b.grantType === 'refresh_token') { rtConflictUsed = true; return {status:400,headers:{'content-type':'application/json'},body:[JSON.stringify({code:'invalid_grant',message:'token rotated elsewhere'})]}; }
  }
  return null;
};
requests.splice(0); responses.clear();
account = {id:'offline-account',secret:{...storedSecret(),deviceOwner:'shared',expiresAt:1},public:{}};
const recovered = invoke('token.ensure');
assert('shared-device refresh conflict triggers automatic device migration',
  typeof recovered.result === 'string' && recovered.result.length > 0
  && requests.some(r => r.url.endsWith('/api/v1/auth/device/approve'))
  && requests.some(r => r.url.endsWith('/api/v1/auth/device')));
console.info('Offline request interception passed; transport-level authentication and production models are not tested.');
