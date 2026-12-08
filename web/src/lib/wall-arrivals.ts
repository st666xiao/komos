import type { Book } from '../api/books'
import type { Series } from '../api/series'

const SEVEN_DAYS = 7 * 24 * 60 * 60 * 1000

export function arrivalRemaining(created: string | undefined, now = Date.now()) {
  const added = Date.parse(created ?? '')
  return added <= now ? Math.max(0, added + SEVEN_DAYS - now) : 0
}

export function bookArrival(book: Pick<Book, 'created' | 'deleted' | 'readProgress'> | undefined) {
  return book && !book.deleted && !book.readProgress ? book.created : undefined
}

export function seriesArrival(series: Pick<Series, 'created' | 'deleted' | 'booksCount' | 'booksReadCount' | 'booksInProgressCount'>) {
  return !series.deleted && series.booksCount > 0 && !series.booksReadCount && !series.booksInProgressCount
    ? series.created : undefined
}
