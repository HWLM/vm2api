import test from 'node:test'
import assert from 'node:assert/strict'
import {
  parseVmQuotaOverride,
  vmQuotaOverrideOf,
} from '../../src/lib/pool/vm-quota-override.mjs'

// vm-quota-override 的新字段纯函数解析测试。
// 原 vm-quota-override.test.mjs 因 base 上 SQLite 移除（`createDatabase` 已不存在）整文件无法加载，
// 这里只测无需 DB 的纯函数，确保本 PR 的新字段解析真的被执行。
test('per-VM session_idle_unbind_seconds / seat_full_policy override parse', () => {
  assert.deepEqual(parseVmQuotaOverride({ session_idle_unbind_seconds: null }), { ok: true, value: null })
  assert.deepEqual(parseVmQuotaOverride({ session_idle_unbind_seconds: 0 }), {
    ok: true,
    value: { session_idle_unbind_seconds: 0 },
  })
  assert.deepEqual(parseVmQuotaOverride({ session_idle_unbind_seconds: 900 }), {
    ok: true,
    value: { session_idle_unbind_seconds: 900 },
  })
  assert.deepEqual(parseVmQuotaOverride({ session_idle_unbind_seconds: 86_400 }), {
    ok: true,
    value: { session_idle_unbind_seconds: 86_400 },
  })
  assert.deepEqual(parseVmQuotaOverride({ seat_full_policy: 'strict_hold' }), {
    ok: true,
    value: { seat_full_policy: 'strict_hold' },
  })
  assert.deepEqual(parseVmQuotaOverride({ seat_full_policy: 'lru_evict' }), {
    ok: true,
    value: { seat_full_policy: 'lru_evict' },
  })
  for (const bad of [-1, 86_401, 1.5, '900']) {
    assert.equal(parseVmQuotaOverride({ session_idle_unbind_seconds: bad }).ok, false, `reject ${String(bad)}`)
  }
  assert.equal(parseVmQuotaOverride({ seat_full_policy: 'evict_all' }).ok, false)
  assert.equal(parseVmQuotaOverride({ seat_full_policy: true }).ok, false)
  assert.deepEqual(
    vmQuotaOverrideOf({ policy: { quota: { session_idle_unbind_seconds: 900, seat_full_policy: 'strict_hold' } } }),
    { session_idle_unbind_seconds: 900, seat_full_policy: 'strict_hold' },
  )
})
