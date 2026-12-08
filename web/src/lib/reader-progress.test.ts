import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createProgressSync, pendingProgressKey, type PendingProgress } from './reader-progress.ts'

function fixture(userId = 'reader-a') {
  const records = new Map<string, string>()
  const storage = {
    getItem: (key: string) => records.get(key) ?? null,
    setItem: (key: string, value: string) => { records.set(key, value) },
    removeItem: (key: string) => { records.delete(key) },
  }
  const writes: (PendingProgress & { finish: () => void; fail: (error: Error) => void })[] = []
  let ownsSession = true
  const sync = createProgressSync({
    userId, bookId: 'book-1', canWrite: () => ownsSession, storage: () => storage,
    send: item => new Promise<void>((finish, fail) => { writes.push({ ...item, finish, fail }) }),
    isConflict: error => error instanceof Error && error.message === 'older',
  })
  return { sync, writes, storage, key: pendingProgressKey(userId, 'book-1'), signOut: () => { ownsSession = false } }
}

function locator(page: number) {
  return { href: `${page}.png`, type: 'image/png', locations: { position: page } }
}

test('离页抢发绕过串行队列，两次离页事件只发送一次最新页', async () => {
  const { sync, writes, storage, key } = fixture()
  sync.stage(locator(2))
  const first = sync.enqueue()
  await Promise.resolve()
  assert.equal(writes.length, 1)

  sync.stage(locator(3))
  const queued = sync.enqueue()
  sync.stage(locator(4))
  const closing = sync.flush()
  assert.deepEqual(writes.map(item => item.locator.locations.position), [2, 4])
  assert.equal(sync.flush(), closing)
  assert.ok(Date.parse(writes[1].modified) > Date.parse(writes[0].modified))
  assert.equal(JSON.parse(storage.getItem(key)!).locator.locations.position, 4)

  writes[0].finish()
  await first
  await Promise.resolve()
  assert.equal(JSON.parse(storage.getItem(key)!).locator.locations.position, 4)
  writes[1].finish()
  await Promise.all([queued, closing])
  assert.equal(storage.getItem(key), null)
  assert.equal(writes.length, 2)
})

test('只恢复当前账号和书比服务器更新的待同步位置', async () => {
  const { sync, storage, writes, key } = fixture()
  const otherKey = pendingProgressKey('reader-b', 'book-1')
  const serverTime = 1_800_000_000_000
  storage.setItem(otherKey, JSON.stringify({ modified: new Date(serverTime + 1).toISOString(), locator: locator(9) }))
  storage.setItem(key, JSON.stringify({ modified: new Date(serverTime).toISOString(), locator: locator(2) }))
  assert.equal(sync.restore(serverTime), undefined)
  assert.equal(storage.getItem(key), null)
  assert.ok(storage.getItem(otherKey))

  const newer = { modified: new Date(serverTime + 1).toISOString(), locator: locator(4) }
  storage.setItem(key, JSON.stringify(newer))
  assert.deepEqual(sync.restore(serverTime), newer)
  const attempt = sync.flush()
  assert.equal(writes[0].modified, newer.modified)
  writes[0].fail(new Error('offline'))
  await attempt
  assert.deepEqual(JSON.parse(storage.getItem(key)!), newer)

  await sync.flush()
  assert.equal(writes.length, 1)
  const retry = sync.enqueue(true)
  await Promise.resolve()
  writes[1].fail(new Error('older'))
  await retry
  assert.equal(storage.getItem(key), null)
  assert.ok(storage.getItem(otherKey))
})

test('账号切换后只保留原账号的待传记录', async () => {
  const { sync, writes, storage, key, signOut } = fixture()
  sync.stage(locator(2))
  const queued = sync.enqueue()
  signOut()
  sync.stage(locator(3))
  await sync.flush()
  await queued
  assert.equal(writes.length, 0)
  assert.equal(JSON.parse(storage.getItem(key)!).locator.locations.position, 2)
})
