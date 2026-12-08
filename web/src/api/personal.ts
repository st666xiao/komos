import { epubSettings, parseAnnotations, type EpubAnnotation, type EpubReaderSettings } from '../lib/epub'
import { readerSettings, type ReaderSettings } from '../lib/reader'
import { api } from './client'

export interface PinnedPage {
  bookId: string
  page: number
  width: number | null
  height: number | null
  isColor: boolean | null
  isAdSuspect: boolean | null
}

export function listPins(signal?: AbortSignal) {
  return api<PinnedPage[]>('/api/rr/v1/pinned-pages?limit=24', { signal })
}

export function readPreferences(signal?: AbortSignal) {
  return api<Record<string, unknown>>('/api/rr/v1/preferences', { signal, cache: 'no-store' })
}

export function updatePreferences(json: Record<string, unknown>) {
  return api<Record<string, unknown>>('/api/rr/v1/preferences', { method: 'PATCH', json })
}

let comicWrites: Promise<unknown> = Promise.resolve()

export function updateComicPreferences(userId: string, currentId: () => string | undefined, changes: Partial<ReaderSettings>) {
  const write = comicWrites.then(async () => {
    if (userId !== currentId()) return
    // The server replaces top-level keys, including the comicReader object.
    const values = await readPreferences()
    if (userId !== currentId()) return
    const existing = values.comicReader
    const comicReader = existing && typeof existing === 'object' && !Array.isArray(existing) ? existing : {}
    const updated = await updatePreferences({ comicReader: { ...comicReader, ...changes } })
    return readerSettings(updated.comicReader)
  })
  comicWrites = write.catch(() => undefined)
  return write
}

let epubWrites: Promise<unknown> = Promise.resolve()

export function updateEpubPreferences(userId: string, currentId: () => string | undefined, changes: Partial<EpubReaderSettings>) {
  const write = epubWrites.then(async () => {
    if (userId !== currentId()) return
    const values = await readPreferences()
    if (userId !== currentId()) return
    const existing = values.epubReader
    const epubReader = existing && typeof existing === 'object' && !Array.isArray(existing) ? existing : {}
    const updated = await updatePreferences({ epubReader: { ...epubReader, ...changes } })
    return epubSettings(updated.epubReader)
  })
  epubWrites = write.catch(() => undefined)
  return write
}

const annotationPath = (bookId: string) => `/api/rr/v1/books/${encodeURIComponent(bookId)}/annotations`

export async function readEpubAnnotations(bookId: string, signal?: AbortSignal): Promise<EpubAnnotation[]> {
  const rows: { id: string }[] = []
  while (true) {
    const after = rows.length ? `&after=${encodeURIComponent(rows[rows.length - 1].id)}` : ''
    const batch = await api<{ id: string }[]>(`${annotationPath(bookId)}?limit=500${after}`, { signal, cache: 'no-store' })
    rows.push(...batch)
    if (batch.length < 500) return parseAnnotations(rows)
  }
}

let annotationWrites: Promise<unknown> = Promise.resolve()

// One after another, so that deleting an entry never overtakes creating it.
function annotationWrite<T>(run: () => Promise<T>): Promise<T> {
  const write = annotationWrites.then(run)
  annotationWrites = write.catch(() => undefined)
  return write
}

export function createEpubAnnotation(bookId: string, json: EpubAnnotation) {
  return annotationWrite(() => api<unknown>(annotationPath(bookId), { method: 'POST', json }))
}

export function updateEpubAnnotation(bookId: string, id: string, json: { note: string }) {
  return annotationWrite(() => api<unknown>(`${annotationPath(bookId)}/${encodeURIComponent(id)}`, { method: 'PATCH', json }))
}

export function deleteEpubAnnotation(bookId: string, id: string) {
  return annotationWrite(() => api<void>(`${annotationPath(bookId)}/${encodeURIComponent(id)}`, { method: 'DELETE' }))
}

export interface SeriesState { hidden: boolean; want: boolean; favorite: boolean }
type BookState = SeriesState

export function seriesState(id: string, signal?: AbortSignal) {
  return api<SeriesState>(`/api/rr/v1/series/${encodeURIComponent(id)}/state`, { signal, cache: 'no-store' })
}

export function updateSeriesState(id: string, json: Partial<SeriesState>) {
  return api<SeriesState>(`/api/rr/v1/series/${encodeURIComponent(id)}/state`, { method: 'PATCH', json })
}

export function bookState(id: string, signal?: AbortSignal) {
  return api<BookState>(`/api/rr/v1/books/${encodeURIComponent(id)}/state`, { signal, cache: 'no-store' })
}

export function updateBookState(id: string, json: Partial<BookState>) {
  return api<BookState>(`/api/rr/v1/books/${encodeURIComponent(id)}/state`, { method: 'PATCH', json })
}

export async function bookPins(id: string, signal?: AbortSignal) {
  const path = `/api/rr/v1/books/${encodeURIComponent(id)}/pinned-pages?includeHidden=true&limit=200`
  const pins: PinnedPage[] = []
  while (true) {
    const batch = await api<PinnedPage[]>(`${path}&offset=${pins.length}`, { signal, cache: 'no-store' })
    pins.push(...batch)
    if (batch.length < 200) return pins
  }
}

export function setPin(id: string, page: number, pinned: boolean) {
  return api<void>(`/api/rr/v1/books/${encodeURIComponent(id)}/pinned-pages/${page}`, { method: pinned ? 'PUT' : 'DELETE' })
}
