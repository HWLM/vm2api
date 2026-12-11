#!/usr/bin/env node
/**
 * 上游同步（一次运行 = 一次 merge，不 rebase）
 *
 * 设计原则（来自 2026-12-11 首次手工同步的教训）：
 * 1. 用 merge 不用 rebase：每个周期只解一次冲突，历史保留，任何一次同步都能单独回退。
 * 2. 迁移号冲突不是 git 冲突：两边各占 031 时 git 不会报错，但上游从 v2.0.104 起
 *    对重复版本前缀直接抛错启动失败。所以必须单独扫目录并把本地的重排到最大号之后。
 * 3. 自动解冲突只允许「白名单文件」（VERSION/CHANGELOG/锁文件/文档），业务文件一律停下，
 *    静默解错比不合并危险得多。
 * 4. 合得上 ≠ 合并正确：proto 加字段这类改动 git 会自动合并、编译期才暴雷，脚本只做
 *    本地能判定的检查（冲突标记/语法/重号），语义正确性交给全量 CI。
 *
 * 用法：
 *   node scripts/sync-upstream.mjs [--upstream-ref main] [--base dev-kratos]
 *                                  [--branch sync/upstream] [--report <path>] [--dry-run]
 *
 * 退出码：0 已合并 / 10 已最新 / 20 需人工解冲突（已中止）/ 30 自检失败 / 40 环境问题
 */

import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

const MIGRATIONS_DIR = 'src/lib/db/pg/pg-migrations'

/** 冲突时可以直接取上游版本的「无语义」文件（按仓库相对路径匹配） */
const AUTO_TAKE_UPSTREAM = [
  /^VERSION$/,
  /^CHANGELOG(\.md)?$/i,
  /^docs\//,
  /^README(\.md)?$/i,
  /^(web\/)?(package-lock\.json|pnpm-lock\.yaml)$/,
]

function arg(name, fallback = null) {
  const hit = process.argv.find((a) => a === `--${name}` || a.startsWith(`--${name}=`))
  if (!hit) return fallback
  if (hit.includes('=')) return hit.slice(hit.indexOf('=') + 1)
  const next = process.argv[process.argv.indexOf(hit) + 1]
  return next && !next.startsWith('--') ? next : true
}

const dryRun = process.argv.includes('--dry-run')

const repoRoot = execFileSync('git', ['rev-parse', '--show-toplevel'], {
  cwd: process.cwd(),
  encoding: 'utf8',
  stdio: ['ignore', 'pipe', 'pipe'],
}).trim()

function git(args, { allowFail = false } = {}) {
  try {
    return execFileSync('git', args, {
      cwd: repoRoot,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim()
  } catch (err) {
    if (allowFail) return null
    throw new Error(`git ${args.join(' ')} 失败: ${String(err.stderr || '').trim() || err.message}`)
  }
}

function gitOk(args) {
  try {
    execFileSync('git', args, { cwd: repoRoot, stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

const upstreamRemote = String(arg('upstream-remote', 'upstream'))
const upstreamRef = String(arg('upstream-ref', 'main'))
const base = String(arg('base', 'dev-kratos'))
const branch = String(arg('branch', 'sync/upstream'))
const reportPath = String(arg('report', path.join(os.tmpdir(), 'upstream-sync-report.md')))

const report = {
  startedAt: new Date().toISOString(),
  upstreamRef,
  resolvedRef: null,
  upstreamSha: null,
  base: null,
  baseSha: null,
  branch,
  upstreamCommits: 0,
  filesChanged: 0,
  conflicts: [],
  resolvedByTakingUpstream: [],
  renumberedMigrations: [],
  validationErrors: [],
  notes: [],
  status: 'unknown',
}

function writeReport() {
  const at = (sha) => (sha ? `\`${sha.slice(0, 12)}\`` : '—')
  const lines = [
    `# 上游同步报告 \`${report.status}\``,
    '',
    `- 时间：${report.finishedAt || report.startedAt}`,
    `- 上游 ref：\`${report.resolvedRef || `upstream/${upstreamRef}`}\` @ ${at(report.upstreamSha)}`,
    `- 基线分支：\`${report.base || base}\` @ ${at(report.baseSha)}`,
    `- 产出分支：\`${branch}\``,
    `- 上游新增提交：${report.upstreamCommits}`,
    `- 变更文件数：${report.filesChanged}`,
  ]
  if (report.message) lines.push(`- 结论：${report.message}`)
  lines.push('')

  if (report.renumberedMigrations.length) {
    lines.push('## 迁移号重排', '', '| 原文件 | 新文件 |', '| --- | --- |')
    for (const r of report.renumberedMigrations) lines.push(`| \`${r.from}\` | \`${r.to}\` |`)
    lines.push('')
  }
  if (report.conflicts.length) {
    lines.push('## 冲突文件', '')
    for (const f of report.conflicts) lines.push(`- \`${f.path}\` — ${f.resolution}`)
    lines.push('')
  }
  if (report.resolvedByTakingUpstream.length) {
    lines.push('## 自动取上游版本（白名单）', '')
    for (const f of report.resolvedByTakingUpstream) lines.push(`- \`${f}\``)
    lines.push('')
  }
  if (report.validationErrors.length) {
    lines.push('## 自检失败', '')
    for (const e of report.validationErrors) lines.push(`- ${e}`)
    lines.push('')
  }
  if (report.notes.length) {
    lines.push('## 备注', '')
    for (const n of report.notes) lines.push(`- ${n}`)
    lines.push('')
  }

  fs.mkdirSync(path.dirname(reportPath), { recursive: true })
  fs.writeFileSync(reportPath, `${lines.join('\n')}\n`, 'utf8')
}

function finish(code, status, message) {
  report.status = status
  report.finishedAt = new Date().toISOString()
  report.message = message
  writeReport()
  // process.exit() 会丢弃管道中未刷新的 stdout，这里同步写，保证 CI 拿得到结论
  fs.writeSync(1, `${JSON.stringify({ status, code, message, report: reportPath }, null, 2)}\n`)
  process.exit(code)
}

// ---------------------------------------------------------------- 前置检查

const dirty = git(['status', '--porcelain', '--untracked-files=no'])
if (dirty) {
  finish(40, 'dirty-worktree', '工作区有未提交改动，脚本不会覆盖它们。')
}

function resolveUpstreamRef() {
  // 依次尝试：远端分支 → tag → 本地 ref（便于用 tag 或临时分支做验证）
  for (const candidate of [`${upstreamRemote}/${upstreamRef}`, `refs/tags/${upstreamRef}`, upstreamRef]) {
    const sha = git(['rev-parse', '--verify', '--quiet', `${candidate}^{commit}`], { allowFail: true })
    if (sha) {
      report.resolvedRef = candidate
      return sha
    }
  }
  return null
}

report.upstreamSha = resolveUpstreamRef()
if (!report.upstreamSha) {
  finish(40, 'missing-ref', `找不到 \`${upstreamRemote}/${upstreamRef}\`（tag 与本地 ref 也没有），请先 fetch。`)
}

report.baseSha = git(['rev-parse', '--verify', '--quiet', `origin/${base}^{commit}`], { allowFail: true }) || git(['rev-parse', '--verify', '--quiet', `${base}^{commit}`], { allowFail: true })
if (!report.baseSha) finish(40, 'missing-base', `找不到基线分支 \`${base}\`。`)
report.base = base

if (gitOk(['merge-base', '--is-ancestor', report.upstreamSha, report.baseSha])) {
  finish(10, 'up-to-date', `\`${base}\` 已包含 ${report.resolvedRef} 的全部提交。`)
}

report.upstreamCommits = Number(git(['rev-list', '--count', `${report.baseSha}..${report.upstreamSha}`]))
report.filesChanged = git(['diff', '--name-only', `${report.baseSha}...${report.upstreamSha}`])
  .split('\n')
  .filter(Boolean).length

// ---------------------------------------------------------------- 合并

if (!dryRun) git(['checkout', '-B', branch, report.baseSha])

const mergeFailed = !gitOk(['merge', '--no-ff', '--no-commit', report.upstreamSha])
const unmerged = git(['diff', '--name-only', '--diff-filter=U'], { allowFail: true }) || ''
const conflictFiles = unmerged.split('\n').map((s) => s.trim()).filter(Boolean)

if (!conflictFiles.length && mergeFailed) {
  git(['merge', '--abort'], { allowFail: true })
  finish(40, 'merge-failed', 'git merge 失败但没有冲突文件，可能是无关历史或本地脏状态，已中止。')
}

if (conflictFiles.length) {
  const isAuto = (file) => AUTO_TAKE_UPSTREAM.some((re) => re.test(file))
  const manualFiles = conflictFiles.filter((f) => !isAuto(f))

  if (manualFiles.length) {
    for (const file of conflictFiles) {
      report.conflicts.push({ path: file, resolution: isAuto(file) ? '自动取上游' : '需人工解决 → 已中止' })
    }
    report.notes.push('业务文件冲突，已执行 git merge --abort，未产生任何提交。')
    git(['merge', '--abort'], { allowFail: true })
    finish(20, 'blocked-conflicts', `需人工解决的冲突文件：${manualFiles.join(', ')}`)
  }

  for (const file of conflictFiles) {
    git(['checkout', '--theirs', '--', file])
    git(['add', '--', file])
    report.resolvedByTakingUpstream.push(file)
    report.conflicts.push({ path: file, resolution: '自动取上游（白名单）' })
  }
  report.notes.push(`自动解决了 ${conflictFiles.length} 个无语义文件冲突（取上游版本）。`)
}

// ---------------------------------------------------------------- 迁移号重排

function renumberMigrations() {
  const dir = path.join(repoRoot, MIGRATIONS_DIR)
  if (!fs.existsSync(dir)) return

  const byPrefix = new Map()
  for (const file of fs.readdirSync(dir).filter((f) => f.endsWith('.sql'))) {
    const m = file.match(/^(\d+)_/)
    if (!m) continue
    const list = byPrefix.get(m[1]) || []
    list.push(file)
    byPrefix.set(m[1], list)
  }

  const upstreamFiles = new Set(
    (git(['ls-tree', '--name-only', `${report.upstreamSha}:${MIGRATIONS_DIR}`], { allowFail: true }) || '')
      .split('\n')
      .map((s) => s.trim())
      .filter(Boolean),
  )

  let maxPrefix = 0
  for (const prefix of byPrefix.keys()) maxPrefix = Math.max(maxPrefix, Number(prefix))

  const toRename = []
  for (const [prefix, list] of byPrefix) {
    if (list.length < 2) continue
    const ours = list.filter((f) => !upstreamFiles.has(f)).sort()
    const theirs = list.filter((f) => upstreamFiles.has(f))
    if (!theirs.length) {
      report.validationErrors.push(`迁移号 ${prefix} 重复但都不在上游（${list.join(', ')}），无法判断归属`)
      continue
    }
    toRename.push(...ours)
  }

  for (const file of toRename.sort()) {
    maxPrefix += 1
    const next = `${String(maxPrefix).padStart(3, '0')}_${file.replace(/^\d+_/, '')}`
    git(['mv', '--', `${MIGRATIONS_DIR}/${file}`, `${MIGRATIONS_DIR}/${next}`])
    report.renumberedMigrations.push({ from: file, to: next })
  }
}

renumberMigrations()

// ---------------------------------------------------------------- 自检

function validate() {
  const changed = git(['diff', '--name-only', 'HEAD']).split('\n').map((s) => s.trim()).filter(Boolean)

  for (const file of changed) {
    const abs = path.join(repoRoot, file)
    if (!fs.existsSync(abs) || fs.statSync(abs).isDirectory()) continue
    if (!/\.(mjs|cjs|js|ts|tsx|rs|sql|json|ya?ml|md|go)$/.test(file)) continue
    const text = fs.readFileSync(abs, 'utf8')
    if (text.includes('<<<<<<< ') || text.includes('>>>>>>> ')) {
      report.validationErrors.push(`残留冲突标记：${file}`)
    }
  }

  const dir = path.join(repoRoot, MIGRATIONS_DIR)
  if (fs.existsSync(dir)) {
    const seen = new Map()
    for (const file of fs.readdirSync(dir).filter((f) => f.endsWith('.sql'))) {
      const m = file.match(/^(\d+)_/)
      if (!m) continue
      if (seen.has(m[1])) report.validationErrors.push(`迁移号重复：${m[1]}（${seen.get(m[1])} / ${file}）`)
      else seen.set(m[1], file)
    }
  }

  // 语法只挡最低级错误；INSERT 列数/占位符这类问题必须靠 CI 的 PG 集成测试
  for (const file of changed) {
    if (!file.endsWith('.mjs')) continue
    const abs = path.join(repoRoot, file)
    if (!fs.existsSync(abs)) continue
    try {
      execFileSync(process.execPath, ['--check', abs], { stdio: 'ignore' })
    } catch {
      report.validationErrors.push(`语法错误：${file}`)
    }
  }
}

validate()

// ---------------------------------------------------------------- 提交

if (!dryRun) {
  git(['add', '-A'])
  const lines = [
    `sync: 合并上游 ${upstreamRef} @ ${report.upstreamSha.slice(0, 8)}`,
    '',
    `上游新增提交：${report.upstreamCommits}`,
    `变更文件：${report.filesChanged}`,
  ]
  if (report.renumberedMigrations.length) {
    lines.push(`迁移重排：${report.renumberedMigrations.map((r) => `${r.from} → ${r.to}`).join('; ')}`)
  }
  if (report.conflicts.length) lines.push(`冲突处理：${report.conflicts.length} 个文件（见 PR 说明）`)
  if (report.validationErrors.length) lines.push(`自检问题：${report.validationErrors.length}（见报告）`)

  const msgFile = path.join(repoRoot, '.git', 'SYNC_MSG')
  fs.writeFileSync(msgFile, lines.join('\n'), 'utf8')
  git(['commit', '--no-verify', '-F', msgFile])
  fs.unlinkSync(msgFile)
}

if (report.validationErrors.length) {
  finish(30, 'validation-failed', `已合并并提交，但自检有 ${report.validationErrors.length} 个问题。`)
}

finish(0, 'merged', `已合并 ${report.upstreamCommits} 个上游提交到 ${branch}。`)
