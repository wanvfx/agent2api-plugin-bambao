#!/usr/bin/env node
/**
 * 构建 bambao provider 插件包。
 *
 *   node scripts/build.mjs
 *
 * 产物：dist/agent2api-wasm-bambao-<version>-wasm32-unknown-unknown.zip
 * 内含 pack.json / wasm.json / bambao.wasm / assets/logo.svg
 */
import { execFileSync } from 'node:child_process'
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync, readdirSync, statSync } from 'node:fs'
import { dirname, join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { createHash } from 'node:crypto'
import { zip } from './zip.mjs'
import { packageWasm, withoutCustomSections } from './package.mjs'

const ROOT = dirname(dirname(fileURLToPath(import.meta.url)))
const pack = JSON.parse(readFileSync(join(ROOT, 'pack.json'), 'utf8'))
const id = pack.id
const version = pack.version
const entry = pack.entry['wasm32-unknown-unknown']
const crateName = entry.replace(/\.wasm$/, '')

console.log(`[build] ${id}@${version}`)

/**
 * 构建前把本机路径从 wasm 里抹掉。
 *
 * 不加这一步，Rust 会把 panic 位置（`core::panic::Location`）里的**本机绝对路径**嵌进二进制，
 * 实测会泄漏：
 *   <盘符>:\Users\<用户名>\<cargo 缓存>\registry\src\...\base64-0.22.1\src\...
 *
 * 规则（顺序很重要，见知识库《Agent2API插件隐私设计规范》§4.4）：
 *   1. 长路径在前，短前缀不要兜底 —— 否则短前缀先匹配会把长路径截断成 `<占位>\用户名\...`
 *   2. 用环境变量构造，绝不把真实用户名写进脚本
 *   3. remap 目标用不含真实语义的占位（/u、/cargo-home），避免二次泄露
 */
const remapFlags = (() => {
  const flags = []
  const home = process.env.USERPROFILE || process.env.HOME || ''
  const cargoHome = process.env.CARGO_HOME || (home ? join(home, '.cargo') : '')
  // 1) 最长最具体的先来：CARGO_HOME（覆盖 registry / git 源码路径）
  if (cargoHome) flags.push(`--remap-path-prefix=${cargoHome}=/cargo-home`)
  // 2) 用户主目录（覆盖 target 等其余本机路径）—— 必须排在 CARGO_HOME 之后
  if (home) flags.push(`--remap-path-prefix=${home}=/u`)
  // 3) 项目根目录（把工作区路径也抹平）
  flags.push(`--remap-path-prefix=${ROOT}=/plugin`)
  return flags
})()

console.log(`[build] 路径脱敏: ${remapFlags.length} 条 remap`)

// 注意：--remap-path-prefix 是 **rustc** 参数，不能直接给 cargo，
// 必须通过 RUSTFLAGS 传递（cargo 会转发给 rustc）。
const existingFlags = process.env.RUSTFLAGS || ''
execFileSync(
  'cargo',
  ['build', '--target', 'wasm32-unknown-unknown', '--release'],
  {
    cwd: ROOT,
    stdio: 'inherit',
    env: {
      ...process.env,
      RUSTFLAGS: [existingFlags, ...remapFlags].filter(Boolean).join(' '),
    },
  },
)

const wasmPath = join(ROOT, 'target', 'wasm32-unknown-unknown', 'release', `${crateName}.wasm`)
const altPath = join(ROOT, 'target', 'wasm32-unknown-unknown', 'release', `agent2api_wasm_bambao.wasm`)
const source = existsSync(wasmPath) ? wasmPath : altPath
if (!existsSync(source)) {
  console.error(`[build] 找不到 wasm 产物：${wasmPath}`)
  process.exit(1)
}
const wasm = withoutCustomSections(readFileSync(source))
const sourceBytes = packageWasm(wasm)
const size = wasm.length
if (size > 16 * 1024 * 1024) {
  console.error(`[build] wasm 超过 16 MiB 上限：${size}`)
  process.exit(1)
}
console.log(`[build] wasm ${(size / 1024).toFixed(0)} KiB`)

const dist = join(ROOT, 'dist')
rmSync(dist, { recursive: true, force: true })
mkdirSync(dist, { recursive: true })

const entries = [
  ['pack.json', join(ROOT, 'pack.json')],
  ['wasm.json', join(ROOT, 'wasm.json')],
  [entry, wasm],
]
const iconDir = pack.icons
if (iconDir) {
  const dir = join(ROOT, iconDir)
  if (existsSync(dir)) {
    for (const name of readdirSync(dir)) {
      const full = join(dir, name)
      if (statSync(full).isFile()) entries.push([`${iconDir}/${name}`, full])
    }
  }
}
if (existsSync(join(ROOT, 'licenses'))) {
  for (const name of readdirSync(join(ROOT, 'licenses'))) {
    entries.push([`licenses/${name}`, join(ROOT, 'licenses', name)])
  }
}

const zipName = `${id}-${version}-wasm32-unknown-unknown.zip`
const buffer = zip(entries.map(([name, path]) => [name, Buffer.isBuffer(path) ? path : readFileSync(path)]))
const out = join(dist, zipName)
writeFileSync(out, buffer)
writeFileSync(`${out}.sha256`, `${createHash('sha256').update(buffer).digest('hex')}  ${zipName}\n`)

console.log(`[build] 已构建：${relative(ROOT, out)}（${buffer.length} 字节）`)
