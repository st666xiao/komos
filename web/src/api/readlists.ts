import { api, ApiError } from './client'
import type { Book } from './books'
import type { CatalogPage } from './pagination'

export interface ReadList {
  id: string
  name: string
  ordered: boolean
  summary: string
  bookIds: string[]
  filtered: boolean
  /** 保存前置条件：详情响应头里的版本，列表接口不带。 */
  version?: string
}

export interface ComicrackMatch {
  readListMatch: { name: string; errorCode: string }
  requests: {
    request: { series: string[]; number: string }
    matches: {
      series: { seriesId: string; title: string; releaseDate: string | null }
      books: { bookId: string; number: string; title: string }[]
    }[]
  }[]
  errorCode: string
}

export interface ReadlistFilters {
  read_status?: 'UNREAD' | 'IN_PROGRESS' | 'READ' | ''
  library_id?: string
  tag?: string
}

function path(id: string) {
  return '/api/v1/readlists/' + encodeURIComponent(id)
}

export function listReadlists(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<ReadList>>(`/api/v1/readlists?${query}`, { signal })
}

export async function getReadlist(id: string, signal?: AbortSignal): Promise<ReadList> {
  let version: string | undefined
  const list = await api<ReadList>(path(id), {
    signal,
    cache: 'no-store',
    onHeaders: headers => { version = headers.get('X-RR-Version') ?? undefined },
  })
  return { ...list, version }
}

/** 每个位置的书，看不到的是 null。 */
export async function readlistSlots(id: string, signal?: AbortSignal) {
  const { slots } = await api<{ slots: (string | null)[] }>(
    `/api/rr/v1/readlists/${encodeURIComponent(id)}/slots`, { signal, cache: 'no-store' })
  return slots
}

export function readlistBooks(id: string, signal?: AbortSignal, filters?: ReadlistFilters) {
  const query = new URLSearchParams({ unpaged: 'true', deleted: 'false' })
  for (const [key, value] of Object.entries(filters ?? {})) {
    if (value) query.set(key, value)
  }
  return api<CatalogPage<Book>>(`${path(id)}/books?${query}`, { signal, cache: 'no-store' })
}

export function containingReadlists(bookId: string, signal?: AbortSignal) {
  return api<ReadList[]>(`/api/v1/books/${encodeURIComponent(bookId)}/readlists`, { signal })
}

/** 带 version 时，列表已被别处改动则 409 且不写入；成功后返回新版本。 */
export async function updateReadlist(
  id: string,
  json: Partial<Pick<ReadList, 'name' | 'ordered' | 'summary' | 'bookIds'>>,
  version?: string,
): Promise<string | undefined> {
  let written: string | undefined
  await api<void>(path(id), {
    method: 'PATCH',
    json,
    headers: version ? { 'X-RR-If-Version': version } : undefined,
    onHeaders: headers => { written = headers.get('X-RR-Version') ?? undefined },
  })
  return written
}

export function deleteReadlist(id: string) {
  return api<void>(path(id), { method: 'DELETE' })
}

export function readlistThumbnail(id: string) {
  return `${path(id)}/thumbnail`
}

export function readlistZip(id: string) {
  return `${path(id)}/file`
}

export function appendToReadlist(list: ReadList, bookId: string) {
  return updateReadlist(list.id, { bookIds: [...list.bookIds, bookId] }, list.version)
}

export function createReadlist(payload: { name: string; summary?: string; ordered: boolean; bookIds: string[] }) {
  return api<ReadList>('/api/v1/readlists', { method: 'POST', json: payload })
}

export function matchComicrack(file: File, signal?: AbortSignal) {
  const form = new FormData()
  form.append('file', file)
  return api<ComicrackMatch>('/api/v1/readlists/match/comicrack', { method: 'POST', form, signal })
}

export function appendBooksToReadlist(list: ReadList, bookIds: string[]) {
  const merged = [...list.bookIds]
  const seen = new Set(merged)
  for (const id of bookIds) {
    if (!seen.has(id)) {
      seen.add(id)
      merged.push(id)
    }
  }
  return updateReadlist(list.id, { bookIds: merged }, list.version)
}

async function optionalReadlistBook(url: string, signal?: AbortSignal) {
  try {
    return await api<Book>(url, { signal, cache: 'no-store' })
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return undefined
    throw error
  }
}

export function getReadlistNextBook(readlistId: string, bookId: string, signal?: AbortSignal) {
  return optionalReadlistBook(`${path(readlistId)}/books/${encodeURIComponent(bookId)}/next`, signal)
}

export function getReadlistPreviousBook(readlistId: string, bookId: string, signal?: AbortSignal) {
  return optionalReadlistBook(`${path(readlistId)}/books/${encodeURIComponent(bookId)}/previous`, signal)
}
