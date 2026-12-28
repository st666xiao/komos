import { api, ApiError } from './client'
import type { SeriesCondition } from './series-facets'
import type { CatalogPage } from './pagination'

export interface Author { name: string; role: string }
export interface BookLink { label: string; url: string }

export interface Book {
  id: string
  libraryId: string
  seriesId: string
  name: string
  seriesTitle: string
  url: string
  created: string
  number: number
  sizeBytes: number
  size: string
  fileLastModified: string
  oneshot: boolean
  deleted: boolean
  metadata: {
    title: string
    summary: string
    number: string
    numberSort: number
    releaseDate: string | null
    isbn: string
    authors: Author[]
    tags: string[]
    links: BookLink[]
    titleLock: boolean
    summaryLock: boolean
    numberLock: boolean
    numberSortLock: boolean
    releaseDateLock: boolean
    authorsLock: boolean
    tagsLock: boolean
    isbnLock: boolean
    linksLock: boolean
  }
  readProgress: { page: number; completed: boolean; readDate: string; deviceName: string | null } | null
  media: { status: string; mediaType: string; pagesCount: number; mediaProfile: string; epubDivinaCompatible: boolean; comment?: string | null }
}

export async function countLibraryBooks(libraryId: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ library_id: libraryId, size: '1', deleted: 'false' })
  return (await api<{ totalElements: number }>(`/api/v1/books?${query}`, { signal, cache: 'no-store' })).totalElements
}

export async function countBooks(libraryId?: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ size: '1', deleted: 'false' })
  if (libraryId && libraryId !== 'all') query.set('library_id', libraryId)
  return (await api<{ totalElements: number }>(`/api/v1/books?${query}`, { signal, cache: 'no-store' })).totalElements
}

export function listBooks(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<Book>>(`/api/v1/books?${query}`, { signal })
}

export function listFilteredBooks(query: URLSearchParams, condition: SeriesCondition, signal: AbortSignal) {
  return api<CatalogPage<Book>>(`/api/v1/books/list?${query}`, { method: 'POST', json: { condition }, signal })
}

export async function listBookAuthors(libraryId: string, signal: AbortSignal) {
  const query = new URLSearchParams({ unpaged: 'true' })
  if (libraryId) query.set('library_id', libraryId)
  return (await api<CatalogPage<Author>>(`/api/v2/authors?${query}`, { signal })).content
}

export async function listBookTags(libraryId: string, signal: AbortSignal) {
  const query = new URLSearchParams({ unpaged: 'true', include: 'BOOK' })
  if (libraryId) query.set('library_id', libraryId)
  return (await api<CatalogPage<string>>(`/api/v2/tags?${query}`, { signal })).content
}

export function listSeriesBooks(id: string, query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<Book>>(`/api/v1/series/${encodeURIComponent(id)}/books?${query}`, { signal })
}

export function onDeck(signal?: AbortSignal) {
  return api<CatalogPage<Book>>('/api/v1/books/ondeck?size=6&credits_as_read=true', { signal })
}

export function getBook(id: string, signal?: AbortSignal) {
  return api<Book>(`/api/v1/books/${encodeURIComponent(id)}`, { signal })
}

export interface PageAnalysis {
  number: number
  isColor?: boolean
  isAdSuspect?: boolean
}

export function bookPageAnalysis(id: string, signal: AbortSignal) {
  return api<PageAnalysis[]>(`/api/v1/books/${encodeURIComponent(id)}/pages?analysis=true`, {
    signal, cache: 'no-store',
  })
}

export function bookThumbnail(id: string) {
  return `/api/v1/books/${encodeURIComponent(id)}/thumbnail`
}

export function pageThumbnail(id: string, page: number) {
  return `/api/v1/books/${encodeURIComponent(id)}/pages/${page}/thumbnail`
}

export function fullPage(id: string, page: number) {
  return `/api/v1/books/${encodeURIComponent(id)}/pages/${page}`
}

async function optionalBook(path: string, signal?: AbortSignal) {
  try {
    return await api<Book>(path, { signal, cache: 'no-store' })
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return undefined
    throw error
  }
}

export function getNextBook(id: string, signal?: AbortSignal) {
  return optionalBook(`/api/v1/books/${encodeURIComponent(id)}/next`, signal)
}

export function getPreviousBook(id: string, signal?: AbortSignal) {
  return optionalBook(`/api/v1/books/${encodeURIComponent(id)}/previous`, signal)
}
