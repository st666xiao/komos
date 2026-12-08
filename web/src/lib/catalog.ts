import type { Book } from '../api/books'
import type { DisplayTitles } from '../api/ext'
import type { Series } from '../api/series'
import { roomPreferences } from './room-preferences'
import { cleanTitle } from './title'

function displayTitle(raw: string, override?: string) {
  return (roomPreferences.localizedTitles.value && override?.trim()) || cleanTitle(raw) || raw
}

export function bookTitle(book: Book, titles: DisplayTitles) {
  return displayTitle(book.metadata.title || book.name, titles.books[book.id]?.zh)
}

export function seriesTitle(series: Series, titles: DisplayTitles) {
  return displayTitle(series.metadata.title || series.name, titles.series[series.id]?.zh)
}

export function bookRoute(id: string, page?: number, context?: string) {
  return { name: 'book', params: { id }, query: { page }, state: { readlistContext: context ?? null } }
}

export function bookRouteFrom(id: string, source: string, page?: number) {
  const target = bookRoute(id, page)
  return { ...target, query: { ...target.query, from: source } }
}

export function seriesRoute(id: string) {
  return { name: 'series', params: { id } }
}

export function libraryRoute(id = 'all') {
  return { name: 'library', params: { id } }
}

export function libraryBooksRoute(id = 'all') {
  return { name: 'library-books', params: { id } }
}

export function readerRoute(id: string, page: number | undefined, context?: unknown, incognito = false) {
  return { name: 'reader', params: { id }, query: { page, context: typeof context === 'string' ? context : undefined, ...(incognito ? { incognito: 'true' } : {}) } }
}

export function readPage(book: Book) {
  return Math.max(1, Math.min(book.media.pagesCount || 1, book.readProgress?.page || 1))
}

export function progressPercent(book: Book) {
  if (book.readProgress?.completed) return 100
  return book.readProgress && book.media.pagesCount
    ? Math.round(100 * readPage(book) / book.media.pagesCount) : 0
}

export function readable(book: Book) {
  return !book.deleted && book.media.status === 'READY'
}

export function resumeBook(books: Book[]) {
  const active = books.filter(book => readable(book) && book.readProgress && !book.readProgress.completed)
  return active.sort((a, b) => (b.readProgress?.readDate ?? '').localeCompare(a.readProgress?.readDate ?? ''))[0]
    ?? books.find(book => readable(book) && !book.readProgress?.completed)
    ?? books.find(readable)
}

export function previewPages(total: number, current: number) {
  const initial = [1, 2, 3, current - 1, current, current + 1, total]
  return [...new Set(initial.filter(page => page >= 1 && page <= total))].sort((a, b) => a - b)
}

export function searchField(field: string, value: string) {
  return { name: 'search', query: { q: field + ':' + JSON.stringify(value) } }
}

export function authorRoute(name: string, library?: string) {
  return {
    name: 'author',
    params: { name },
    query: library && library !== 'all' ? { library } : {},
  }
}

export function circleRoute(name: string, library?: string) {
  return {
    name: 'circle',
    params: { name },
    query: library && library !== 'all' ? { library } : {},
  }
}

export function creatorsRoute(kind: 'author' | 'circle' = 'author', library?: string) {
  return {
    name: kind === 'circle' ? 'creators-circles' : 'creators-authors',
    query: library && library !== 'all' ? { library } : {},
  }
}

export function doujinBrowseRoute(kind: 'parodies' | 'events' | 'translators', library = 'all') {
  return {
    name: `doujin-${kind}`,
    params: { id: library || 'all' },
  }
}

export function doujinBrowseDetailRoute(kind: 'parodies' | 'events' | 'translators', name: string, library = 'all') {
  return {
    name: `doujin-${kind}-detail`,
    params: { id: library || 'all', name },
  }
}

export function bookFormat(book: Book) {
  const formats: Record<string, string> = {
    'application/zip': 'CBZ', 'application/x-rar-compressed': 'CBR',
    'application/pdf': 'PDF', 'application/epub+zip': 'EPUB',
  }
  const extension = book.url.split('.').at(-1)?.toUpperCase()
  return formats[book.media.mediaType.split(';')[0]] || (extension && /^[A-Z0-9]{2,5}$/.test(extension) ? extension : '')
}
