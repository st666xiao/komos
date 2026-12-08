export const devices = ['kobo', 'koreader', 'opds'] as const
export type Device = typeof devices[number]

export const deviceLabel = { kobo: 'meKobo', koreader: 'meKOReader', opds: 'meOpds' } as const
export const deviceComment = { kobo: 'meKoboKey', koreader: 'meKOReaderKey', opds: 'meOpdsKey' } as const
export const deviceRole = { kobo: 'KOBO_SYNC', koreader: 'KOREADER_SYNC', opds: null } as const

export function keyPurpose(comment: string): Device | undefined {
  if (/\bkoreader\b/i.test(comment)) return 'koreader'
  if (/\bkobo\b/i.test(comment)) return 'kobo'
  if (/\b(opds|mihon|komelia|panels|tachiyomi|chunky|kybook)\b/i.test(comment)) return 'opds'
}

export function loginMethod(source: string | null) {
  if (source?.startsWith('OAuth2:')) return 'oauth'
  if (source === 'Password') return 'password'
  if (source === 'RememberMe') return 'remember'
  if (source === 'ApiKey') return 'key'
  return 'other'
}

const DAY = 24 * 60 * 60 * 1000

/** Whole days since a key was last used, or since it was created if it never was. */
export function keyIdleDays(key: { createdDate: string; lastUsedAt?: string | null }, now = Date.now()) {
  const since = Date.parse(key.lastUsedAt ?? key.createdDate)
  return Number.isNaN(since) ? 0 : Math.max(0, Math.floor((now - since) / DAY))
}

export function keyIsStale(key: Parameters<typeof keyIdleDays>[0], now = Date.now()) {
  return keyIdleDays(key, now) >= 90
}

const date = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium' })
const dateTime = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'short', timeStyle: 'short' })

export function formatDate(value: string | null, time = false) {
  if (!value) return '—'
  const parsed = new Date(value)
  return Number.isNaN(parsed.getTime()) ? '—' : (time ? dateTime : date).format(parsed)
}
