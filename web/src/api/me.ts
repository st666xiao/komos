import { api } from './client'
import type { CatalogPage } from './pagination'

const me = '/api/v2/users/me'

export interface PersonalKey {
  id: string
  comment: string
  createdDate: string
}

export interface KeyUse {
  id: string
  lastUsedAt: string | null
}

export interface LoginEvent {
  userId?: string | null
  email?: string | null
  apiKeyComment: string | null
  ip: string | null
  userAgent: string | null
  success: boolean
  dateTime: string | null
  source: string | null
}

export async function finishedSince(since: Date, signal?: AbortSignal): Promise<number> {
  const query = new URLSearchParams({ since: since.toISOString() })
  const { count } = await api<{ count: number }>('/api/rr/v1/me/finished-count?' + query, { signal, cache: 'no-store' })
  return count
}

export interface FinishedBook {
  bookId: string
  libraryId: string
  title: string
  seriesTitle: string
  finishedAt: string
}

export function finishedMonths(bounds: Date[], signal?: AbortSignal) {
  const query = new URLSearchParams({ bounds: bounds.map(bound => bound.toISOString()).join(',') })
  return api<{ counts: number[]; earliest: string | null }>('/api/rr/v1/me/finished-months?' + query, { signal, cache: 'no-store' })
}

export async function finishedBetween(since: Date, until: Date, signal?: AbortSignal): Promise<FinishedBook[]> {
  const size = 500
  const books: FinishedBook[] = []
  for (let page = 0; ; page++) {
    const query = new URLSearchParams({ since: since.toISOString(), until: until.toISOString(), page: String(page), size: String(size) })
    const { content } = await api<{ content: FinishedBook[] }>('/api/rr/v1/me/finished?' + query, { signal, cache: 'no-store' })
    books.push(...content)
    if (content.length < size) return books
  }
}

/** Keys with the time they were last used. */
export async function listKeyUse(signal?: AbortSignal): Promise<(PersonalKey & { lastUsedAt: string | null })[]> {
  const [keys, uses] = await Promise.all([listApiKeys(signal), apiKeyUse(signal)])
  const lastUse = new Map(uses.map(use => [use.id, use.lastUsedAt]))
  return keys.map(key => ({ ...key, lastUsedAt: lastUse.get(key.id) ?? null }))
}

export async function listApiKeys(signal?: AbortSignal): Promise<PersonalKey[]> {
  const keys = await api<PersonalKey[]>(me + '/api-keys', { signal, cache: 'no-store' })
  return keys.map(({ id, comment, createdDate }) => ({ id, comment, createdDate }))
}

export function apiKeyUse(signal?: AbortSignal) {
  return api<KeyUse[]>('/api/rr/v1/auth/api-keys', { signal, cache: 'no-store' })
}

export function logoutOtherDevices() {
  return api<void>('/api/rr/v1/auth/logout-others', { method: 'POST' })
}

export function createApiKey(comment: string) {
  return api<PersonalKey & { key: string }>(me + '/api-keys', { method: 'POST', json: { comment }, cache: 'no-store' })
}

export function revokeApiKey(id: string) {
  return api<void>(me + '/api-keys/' + encodeURIComponent(id), { method: 'DELETE' })
}

export function resetKoboSync(keyId: string) {
  const query = new URLSearchParams({ key_id: keyId })
  return api<void>('/api/v1/syncpoints/me?' + query, { method: 'DELETE' })
}

export async function recentLogins(signal?: AbortSignal, participant?: { id: string; email: string } | true) {
  const cutoff = Date.now() - 30 * 24 * 60 * 60 * 1000
  const events: LoginEvent[] = []
  const size = 100
  for (let page = 0; ; page++) {
    const result = await api<CatalogPage<LoginEvent>>(
      (participant ? '/api/v2/users' : me) + '/authentication-activity?sort=dateTime,desc&size=' + size + '&page=' + page,
      { signal, cache: 'no-store' },
    )
    const recent = result.content.filter(event => event.dateTime && Date.parse(event.dateTime) >= cutoff)
    events.push(...recent.filter(event => !participant || participant === true
      || event.userId === participant.id || event.email === participant.email))
    if (page + 1 >= result.totalPages || recent.length < result.content.length) return events
  }
}

export function changePassword(currentPassword: string, newPassword: string) {
  return api<void>('/api/rr/v1/auth/password', {
    method: 'POST', json: { currentPassword, newPassword }, handleUnauthorized: false,
  })
}
