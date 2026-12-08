import { api, ApiError, describeApiError } from './client'

export interface DisplayTitle { zh: string; source?: string }
type Titles = Record<string, DisplayTitle>
export interface DisplayTitles { books: Titles; series: Titles }
export interface BookRating {
  eh?: number
  eh_fav?: number
  dl?: number
  dl_count?: number
  w?: string
  w2?: string
  ba?: number
}

export type MoverDir = 'all' | 'up' | 'down' | 'new'

export interface MoverItem {
  book_id: string
  gid?: number | null
  eh: number
  was: number | null
  delta: number | null
  since: string | null
  new?: boolean
}

export interface RatingsMoversResponse {
  days: number
  dir: MoverDir
  history_days: number
  first_day: string | null
  items: MoverItem[]
}

export interface RatingsRefreshLast {
  at: number
  refreshed: number
  changed: number
  new_high: number
}

export interface RatingsRefreshStatus {
  running: boolean
  forced: boolean
  newest_fetch_at: number | null
  failed?: boolean
  galleries?: number
  due?: number
  never_fetched?: number
  history_days?: number
  last_error?: string | null
  last?: RatingsRefreshLast | null
}

async function optional<T>(path: string, empty: T, signal?: AbortSignal) {
  try {
    return await api<T>(path, { signal, cache: 'no-store' })
  } catch (error) {
    if (signal?.aborted || (error instanceof ApiError && [0, 502, 503].includes(error.status))) return empty
    throw error
  }
}

export function displayTitles(signal?: AbortSignal) {
  return optional<DisplayTitles>('/api/ext/display-titles', { books: {}, series: {} }, signal)
}

export function writeDisplayTitle(entity: 'books' | 'series', id: string, zh: string | null) {
  return api<{ display_title: DisplayTitle | null }>(`/api/ext/${entity}/${encodeURIComponent(id)}/display-title`, {
    method: zh === null ? 'DELETE' : 'PUT',
    ...(zh === null ? {} : { json: { zh } }),
  })
}

export function ratings(signal?: AbortSignal) {
  return optional<Record<string, BookRating>>('/api/ext/ratings', {}, signal)
}

export async function ratingsWithState(
  signal?: AbortSignal,
): Promise<{ scores: Record<string, BookRating>; online: boolean; configured: boolean }> {
  try {
    const scores = await api<Record<string, BookRating>>('/api/ext/ratings', { signal, cache: 'no-store' })
    return { scores, online: true, configured: true }
  } catch (error) {
    if (signal?.aborted || (error instanceof ApiError && [0, 502, 503, 504].includes(error.status))) {
      // 503 means the server has no scraper configured; other failures mean it is configured but unreachable.
      const configured = !(error instanceof ApiError && error.status === 503)
      return { scores: {}, online: false, configured }
    }
    throw error
  }
}

export function ratingsMovers(
  params: { days?: number; dir?: MoverDir; limit?: number } = {},
  signal?: AbortSignal,
) {
  const qs = new URLSearchParams()
  if (params.days != null) qs.set('days', String(params.days))
  if (params.dir != null) qs.set('dir', params.dir)
  if (params.limit != null) qs.set('limit', String(params.limit))
  const query = qs.toString()
  return api<RatingsMoversResponse>(`/api/ext/ratings/movers${query ? `?${query}` : ''}`, { signal, cache: 'no-store' })
}

export function ratingsRefreshStatus(signal?: AbortSignal) {
  return api<RatingsRefreshStatus>('/api/ext/ratings/refresh/status', { signal, cache: 'no-store' })
}

export function ratingsRefresh() {
  return api<RatingsRefreshStatus>('/api/ext/ratings/refresh', { method: 'POST', cache: 'no-store' })
}

export type ExternalSource = 'ehentai' | 'dlsite' | 'bangumi'

export interface ExternalEntry {
  matched: boolean
  source?: string
  id?: number
  gid?: number
  token?: string
  workno?: string
  title?: string
  title_cn?: string
  aliases?: string[]
  platform?: string | null
  is_series?: boolean
  url?: string
  rating?: number | null
  rating_count?: number | null
  rank?: number | null
  dl_count?: number | null
  publisher?: string | null
  magazine?: string | null
  date?: string | null
  volumes?: number | null
  authors?: { name: string; role?: string }[]
  summary?: string
  tags?: { value?: string; value_zh?: string | null; display?: string; name?: string; count?: number }[]
  genres?: string[]
  display_title?: { zh: string } | null
  fetched_at?: number | string | null
  stale?: boolean
  current_gid?: number | string | null
  current_key?: string | null
  newer_version?: { gid: number; token: string; url?: string; posted?: string; pages?: number } | null
  pages?: number
  candidates?: UnmatchedCandidate[]
  error?: string
  reason?: string
  score?: number | null
  evidence?: Record<string, number | string | boolean | null> | null
  bind_method?: string | null
}

export interface ExternalComments {
  comments: { user: string; score: string | null; text: string }[]
}

export interface UnmatchedCandidate {
  id?: number
  gid?: number
  token?: string
  workno?: string
  url?: string
  title?: string
  title_cn?: string
  thumb?: string | null
  cover?: string | null
  score?: number | null
  evidence?: Record<string, number | string | boolean | null> | null
}

export interface UnmatchedItem {
  source: ExternalSource
  target_id: string
  target_kind: 'book' | 'series'
  title: string
  display_title?: string | null
  library_id: string
  series_id: string
  cover_url: string
  reason?: string | null
  score?: number | null
  trigger?: string | null
  at?: number | null
  candidates?: UnmatchedCandidate[]
}

export interface IdleMatchStatus {
  enabled?: boolean
  running?: boolean
  in_window?: boolean
  window?: string | null
  today_done?: number
  processed_today?: number
  pending?: number
  remaining?: number
  paused?: boolean
  paused_until?: number | null
  pause_reason?: string | null
}

export function describeExtError(error: unknown): string {
  if (error instanceof ApiError && error.serverMessage.trim()) return error.serverMessage.trim()
  return describeApiError(error)
}

function sourceReadPath(source: ExternalSource, id: string) {
  const safeId = encodeURIComponent(id)
  return {
    ehentai: `books/${safeId}`,
    dlsite: `books/${safeId}/dlsite`,
    bangumi: `series/${safeId}/bangumi`,
  }[source]
}

export function externalDetails(source: ExternalSource, id: string, signal?: AbortSignal) {
  return api<ExternalEntry>(`/api/ext/${sourceReadPath(source, id)}`, { signal, cache: 'no-store' })
    .catch(() => null)
}

export function matchExternal(source: ExternalSource, id: string, title?: string) {
  const safeId = encodeURIComponent(id)
  const path = {
    ehentai: `books/${safeId}/match`,
    dlsite: `books/${safeId}/dlsite/match`,
    bangumi: `series/${safeId}/bangumi/match`,
  }[source]
  const query = title ? '?' + new URLSearchParams({ title }).toString() : ''
  return api<ExternalEntry>(`/api/ext/${path}${query}`, { method: 'POST', cache: 'no-store' })
}

export function bindExternal(source: ExternalSource, id: string, refValue: string) {
  const safeId = encodeURIComponent(id)
  const value = refValue.trim()
  if (source === 'ehentai') {
    return api<ExternalEntry>(`/api/ext/books/${safeId}/bind`, {
      method: 'POST',
      json: { gallery: value },
      cache: 'no-store',
    })
  }
  if (source === 'dlsite') {
    return api<ExternalEntry>(`/api/ext/books/${safeId}/dlsite/bind`, {
      method: 'POST',
      json: { work: value },
      cache: 'no-store',
    })
  }
  return api<ExternalEntry>(`/api/ext/series/${safeId}/bangumi/bind`, {
    method: 'POST',
    json: { subject: value },
    cache: 'no-store',
  })
}

export function refreshExternal(source: ExternalSource, id: string) {
  const safeId = encodeURIComponent(id)
  const path = {
    ehentai: `books/${safeId}/refresh`,
    dlsite: `books/${safeId}/dlsite/refresh`,
    bangumi: `series/${safeId}/bangumi/refresh`,
  }[source]
  return api<ExternalEntry>(`/api/ext/${path}`, { method: 'POST', cache: 'no-store' })
}

export function unbindExternal(source: ExternalSource, id: string) {
  const safeId = encodeURIComponent(id)
  const path = {
    ehentai: `books/${safeId}/binding`,
    dlsite: `books/${safeId}/dlsite`,
    bangumi: `series/${safeId}/bangumi`,
  }[source]
  return api<ExternalEntry>(`/api/ext/${path}`, { method: 'DELETE', cache: 'no-store' })
}

export function listUnmatched(source: 'all' | ExternalSource = 'all', limit = 500, signal?: AbortSignal) {
  const params = new URLSearchParams({ source, limit: String(limit) })
  return api<UnmatchedItem[]>(`/api/ext/unmatched?${params.toString()}`, { signal, cache: 'no-store' })
}

export function getIdleMatchStatus(signal?: AbortSignal) {
  return api<IdleMatchStatus>('/api/ext/idle-match/status', { signal, cache: 'no-store' })
}

export function pauseIdleMatch(hours = 24) {
  return api<IdleMatchStatus>('/api/ext/idle-match/pause', {
    method: 'POST',
    json: { hours },
    cache: 'no-store',
  })
}

export function resumeIdleMatch() {
  return api<IdleMatchStatus>('/api/ext/idle-match/resume', {
    method: 'POST',
    cache: 'no-store',
  })
}

export function runIdleMatchNow() {
  return api<Record<string, unknown>>('/api/ext/idle-match/run-now', {
    method: 'POST',
    cache: 'no-store',
  })
}

export function externalComments(id: string, signal?: AbortSignal) {
  return api<ExternalComments>(`/api/ext/books/${encodeURIComponent(id)}/comments`, { signal, cache: 'no-store' })
}

export function externalLink(url?: string) {
  try {
    const parsed = new URL(url ?? '')
    if (['http:', 'https:'].includes(parsed.protocol)) return parsed.href
  } catch {
    return undefined
  }
}
