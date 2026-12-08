import type { EpubLocator } from './epub'

export interface PendingProgress {
  modified: string
  locator: EpubLocator
}

export function pendingProgressKey(userId: string, bookId: string) {
  return `komga-reader-pending:${encodeURIComponent(userId)}:${encodeURIComponent(bookId)}`
}

export function createProgressSync({ userId, bookId, canWrite, send, isConflict, onState, storage = () => localStorage }: {
  userId: string
  bookId: string
  canWrite: () => boolean
  send: (item: PendingProgress) => Promise<void>
  isConflict: (error: unknown) => boolean
  onState?: (state: 'synced' | 'syncing' | 'pending', error?: unknown) => void
  storage?: () => Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
}) {
  const key = pendingProgressKey(userId, bookId)
  let latest: PendingProgress | undefined
  let attempted: PendingProgress | undefined
  let modified = 0
  let queue = Promise.resolve()
  const inFlight = new Map<PendingProgress, Promise<void>>()

  function readStored(): PendingProgress | undefined {
    try {
      const stored = JSON.parse(storage().getItem(key) ?? 'null') as Partial<PendingProgress> | null
      if (stored?.locator?.href && stored.locator.locations && typeof stored.modified === 'string'
        && Number.isFinite(Date.parse(stored.modified))) return stored as PendingProgress
    } catch { /* 阅读进度可在禁用存储时继续同步。 */ }
  }

  function clearStored(through: number) {
    try {
      const stored = readStored()
      if (stored && Date.parse(stored.modified) <= through) storage().removeItem(key)
    } catch { /* 下次打开会按服务器时间再次检查。 */ }
  }

  function restore(serverTime: number, usable: (item: PendingProgress) => boolean = () => true) {
    if (!canWrite()) return
    modified = Math.max(modified, serverTime)
    const stored = readStored()
    if (stored && Date.parse(stored.modified) > serverTime && usable(stored)) {
      latest = stored
      modified = Math.max(modified, Date.parse(stored.modified))
      return stored
    }
    if (stored) clearStored(Date.parse(stored.modified))
  }

  function stage(locator: EpubLocator) {
    if (!canWrite()) return
    const stored = readStored()
    modified = Math.max(Date.now(), modified, stored ? Date.parse(stored.modified) : 0) + 1
    latest = { locator, modified: new Date(modified).toISOString() }
    try { storage().setItem(key, JSON.stringify(latest)) } catch { /* 仍可尝试送达服务器。 */ }
  }

  function sendLatest(item: PendingProgress | undefined, retry = false): Promise<void> {
    if (!item || item !== latest || !canWrite()) return Promise.resolve()
    const sending = inFlight.get(item)
    if (sending) return sending
    if (!retry && attempted === item) return Promise.resolve()
    attempted = item
    const issuedAt = Date.parse(item.modified)
    onState?.('syncing')
    const done = send(item).then(finish, error => {
      if (isConflict(error)) finish()
      else if (latest === item) onState?.('pending', error)
    }).finally(() => { inFlight.delete(item) })
    inFlight.set(item, done)
    return done

    function finish() {
      clearStored(issuedAt)
      if (latest === item) {
        latest = undefined
        onState?.('synced')
      }
    }
  }

  return {
    restore,
    stage,
    hasPending: () => !!latest,
    enqueue(retry = false) {
      const item = latest
      queue = queue.then(() => sendLatest(item, retry))
      return queue
    },
    // 离页时必须在事件回调内启动请求。服务端按 modified 拒绝乱序到达的旧位置。
    flush: () => sendLatest(latest),
  }
}
