import assert from 'node:assert/strict'
import { test } from 'node:test'
import { keyIdleDays, keyIsStale } from '../components/me/details.ts'

const now = Date.parse('2026-11-25T12:00:00Z')

test('密钥满 90 天没用才提醒，从没用过的按创建时间算', () => {
  const key = (createdDate: string, lastUsedAt: string | null) => ({ createdDate, lastUsedAt })
  assert.equal(keyIsStale(key('2026-05-01T00:00:00Z', '2026-08-27T12:00:01Z'), now), false)
  assert.equal(keyIsStale(key('2026-05-01T00:00:00Z', '2026-08-27T12:00:00Z'), now), true)
  assert.equal(keyIdleDays(key('2026-05-01T00:00:00Z', '2026-07-27T00:00:00Z'), now), 121)
  assert.equal(keyIsStale(key('2026-11-20T00:00:00Z', null), now), false)
  assert.equal(keyIsStale(key('2026-05-01T00:00:00Z', null), now), true)
  assert.equal(keyIsStale(key('', null), now), false)
})
