import { api } from './client'
import type { SearchHit } from './search'

export type SieveSource = 'new' | 'unread' | 'all'
export type TriageEntry = { kind: 'book' | 'series'; id: string; title: string; empty?: boolean; hiddenUpdatedAt?: string | null }
export type PersonalTab = 'hidden' | 'want' | 'favorite'
const searchSize = 24

function search(query: URLSearchParams, signal: AbortSignal) {
  return api<{ content: SearchHit[]; totalElements: number }>(`/api/rr/v1/search?${query}`, { signal, cache: 'no-store' })
}

function bookEntry(hit: SearchHit): TriageEntry {
  return { kind: 'book', id: hit.id, title: hit.displayTitle || hit.title, hiddenUpdatedAt: hit.hiddenUpdatedAt }
}

export async function sieveCandidates(source: SieveSource, library: string, later: Set<string>, signal: AbortSignal) {
  const query = new URLSearchParams({ sort: source === 'new' ? 'createdDate' : 'title', want: 'false', size: String(searchSize) })
  if (source === 'unread') query.set('readStatus', 'UNREAD')
  if (library !== 'all') query.set('libraryId', library)
  for (let page = 0; ; page++) {
    query.set('page', String(page))
    const result = await search(query, signal)
    const candidates = result.content.filter(hit => !later.has(hit.id))
    const hasMore = (page + 1) * searchSize < result.totalElements
    if (candidates.length || !hasMore || !result.content.length) return { candidates, hasMore }
  }
}

async function personalHits(tab: PersonalTab, library: string, signal: AbortSignal) {
  const size = 100
  const query = new URLSearchParams({ [tab]: 'true', includeHidden: 'true', sort: 'title', size: String(size) })
  if (library !== 'all') query.set('libraryId', library)
  const hits: SearchHit[] = []
  for (let page = 0; ; page++) {
    query.set('page', String(page))
    const result = await search(query, signal)
    hits.push(...result.content)
    if ((page + 1) * size >= result.totalElements || !result.content.length) return hits
  }
}

interface PersonalSeries {
  id: string
  title: string
  displayTitle: string | null
  booksCount: number
  hiddenUpdatedAt?: string | null
}

async function personalSeries(state: PersonalTab, library: string, signal: AbortSignal): Promise<TriageEntry[]> {
  const size = 100
  const query = new URLSearchParams({ state, size: String(size) })
  if (library !== 'all') query.set('libraryId', library)
  const entries: TriageEntry[] = []
  for (let page = 0; ; page++) {
    query.set('page', String(page))
    const result = await api<{ content: PersonalSeries[]; totalElements: number }>(
      `/api/rr/v1/personal-series?${query}`, { signal, cache: 'no-store' })
    entries.push(...result.content.map(series => ({
      kind: 'series' as const, id: series.id, title: series.displayTitle || series.title,
      empty: !series.booksCount, hiddenUpdatedAt: series.hiddenUpdatedAt,
    })))
    if ((page + 1) * size >= result.totalElements || !result.content.length) return entries
  }
}

export async function personalEntries(tab: PersonalTab, library: string, signal: AbortSignal): Promise<TriageEntry[]> {
  const [series, hits] = await Promise.all([personalSeries(tab, library, signal), personalHits(tab, library, signal)])
  if (tab !== 'hidden') return [...series, ...hits.map(bookEntry)]

  // Search reports inherited hidden flags too. Restore the series at its own level
  // and give separately hidden volumes their own entries.
  const books = hits.filter(hit => hit.hiddenUpdatedAt != null).map(bookEntry)
  return [...series, ...books].sort((a, b) => (b.hiddenUpdatedAt ?? '').localeCompare(a.hiddenUpdatedAt ?? ''))
}

export async function favoriteIds(kind: 'book' | 'series', library: string, signal: AbortSignal) {
  const rows = kind === 'series'
    ? await personalSeries('favorite', library, signal)
    : await personalHits('favorite', library, signal)
  return new Set(rows.map(item => item.id))
}
