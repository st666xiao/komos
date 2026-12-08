import { getBook, listSeriesBooks, pageThumbnail } from '../api/books'
import { changeCover } from '../api/catalogManagement'
import { bookPins, setPin } from '../api/personal'
import {
  sourceChapters, sourceDetail, sourceImage, sourcePages, sourceProgress, writeSourceProgress,
} from '../api/plugins'
import {
  beginSession, getProgression, imageFile, loadPublication, pageAddress, putProgression, trackSession,
  type ReaderPage,
} from '../api/reader'
import { getReadlist, readlistBooks } from '../api/readlists'
import { getSeries } from '../api/series'
import { readable } from './catalog'
import type { Direction } from './reader'

export function libraryReaderData(id: string, listId?: string) {
  return {
    book: (signal: AbortSignal) => getBook(id, signal),
    publication: loadPublication,
    series: getSeries,
    async order(seriesId: string, signal: AbortSignal) {
      if (listId) {
        const [list, { content }] = await Promise.all([getReadlist(listId, signal), readlistBooks(listId, signal)])
        const readableIds = new Set(content.filter(readable).map(book => book.id))
        return { name: list.name, bookIds: list.bookIds.filter(bookId => readableIds.has(bookId)) }
      }
      const { content } = await listSeriesBooks(seriesId,
        new URLSearchParams({ unpaged: 'true', deleted: 'false', sort: 'metadata.numberSort,asc' }), signal)
      return { name: '', bookIds: content.filter(readable).map(book => book.id) }
    },
    pins: (signal: AbortSignal) => bookPins(id, signal),
    pin: (page: number, add: boolean) => setPin(id, page, add),
    page: (number: number, convert: boolean) => pageAddress(id, number, convert),
    thumbnail: (number: number) => pageThumbnail(id, number),
    image: (page: ReaderPage, originalPdf: boolean | undefined) => imageFile(id, page, false, originalPdf),
    async cover(entity: 'books' | 'series' | 'readlists', owner: string, page: ReaderPage, convert: boolean) {
      await changeCover(entity, owner, await imageFile(id, page, convert))
    },
    progress: (signal: AbortSignal) => getProgression(id, signal),
    putProgress: (locator: Parameters<typeof putProgression>[1], modified: string) => putProgression(id, locator, modified),
    begin: (page: number) => beginSession(id, page),
    track: (session: string, page: number, end = false) => trackSession(id, session, page, end),
  }
}

const directions: Partial<Record<string, Direction>> = { leftToRight: 'ltr', rightToLeft: 'rtl', vertical: 'vertical' }

type PendingSourcePosition = { page: number; pages: number }

export function sourceReaderData(id: string, item: string, chapter: string, canWrite: () => boolean, onError: () => void) {
  let session = ''
  let titles: { itemTitle: string; chapterTitle: string } | undefined
  let pending: PendingSourcePosition | undefined
  let inFlight: Promise<void> | undefined

  async function load(signal: AbortSignal, incognito: boolean) {
    const [detail, chapters, saved] = await Promise.all([
      sourceDetail(id, item, signal),
      sourceChapters(id, item, signal),
      incognito ? undefined : sourceProgress(id, item, signal).catch(() => undefined),
    ])
    const selected = chapters.find(entry => entry.id === chapter)
    if (!selected) return null
    const result = await sourcePages(id, item, chapter, signal)
    if (signal.aborted) return null
    session = result.session
    titles = { itemTitle: detail.item.title, chapterTitle: selected.title }
    const pages = result.pages.map(({ number }): ReaderPage => ({
      number, fileName: String(number), mediaType: '', width: null, height: null,
    }))
    const dated = chapters.every(entry => entry.published !== null)
      ? [...chapters].sort((a, b) => (a.published ?? 0) - (b.published ?? 0)) : chapters
    return {
      ...titles, direction: directions[detail.direction], sequence: dated.map(entry => entry.id),
      openingProgress: saved?.chapters.find(entry => entry.chapter === chapter) ?? null,
      publication: { pages, positions: [], chapters: [], frameOnly: false, pdf: false },
    }
  }

  function flush(): Promise<void> {
    if (inFlight) return inFlight
    if (!pending || !titles || !canWrite()) return Promise.resolve()
    const labels = titles
    inFlight = (async () => {
      while (pending && canWrite()) {
        const target: PendingSourcePosition = pending
        try { await writeSourceProgress(id, { item, chapter, ...labels, ...target }) }
        catch {
          if (target !== pending) continue
          onError()
          return
        }
        if (target === pending) pending = undefined
      }
    })().finally(() => { inFlight = undefined })
    return inFlight
  }

  return {
    item, chapter, load, flush,
    page: (number: number) => sourceImage(id, session, number),
    record(page: number, pages: number, enqueue: boolean) {
      pending = { page, pages }
      if (enqueue && navigator.onLine) void flush()
    },
  }
}
