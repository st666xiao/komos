import { getBook } from './books'
import { api } from './client'
import type { CatalogPage } from './pagination'

const root = '/api/rr/v1/admin'

interface PosterCounts {
  none: number
  failed: number
  blank: number
  total: number
}

export interface Checkup {
  mediaProblems: { error: number; unsupported: number; outdated: number; total: number }
  duplicateFiles: {
    confirmedGroups: number
    confirmedBooks: number
    extraBytes: number
    pendingGroups: number
    pendingBooks: number
  }
  missingPosters: PosterCounts & { books: PosterCounts; series: PosterCounts; backfillPendingBooks: number }
  unavailableLibraries: number
  fullHashProgress: { hashed: number; total: number; remaining: number }
}

export function readCheckup(signal?: AbortSignal) {
  return api<Checkup>(root + '/checkup', { signal, cache: 'no-store' })
}

export type ProblemFilter = 'all' | 'error' | 'unsupported' | 'outdated'

export interface MediaProblem {
  bookId: string
  title: string
  path: string
  libraryId: string
  libraryName: string
  libraryAllowFileWrites: boolean
  mediaStatus: Uppercase<Exclude<ProblemFilter, 'all'>>
  comment: string
  updatedAt: string
  staleOnDisk: boolean
}

export function mediaProblems(status: ProblemFilter, library: string, page: number, signal?: AbortSignal, size = 20) {
  const query = new URLSearchParams({ status, page: String(page), size: String(size) })
  if (library) query.set('libraryId', library)
  if (status === 'outdated' || status === 'all') query.set('checkDisk', 'true')
  return api<CatalogPage<MediaProblem>>(root + '/media-problems?' + query, { signal, cache: 'no-store' })
}

export class BookFileScopeError extends Error {}

export async function deleteBookFile(id: string, keepBookId?: string) {
  const book = await getBook(id)
  if (book.deleted) throw new BookFileScopeError('这本书已删除，请刷新列表。')
  if (book.oneshot) throw new BookFileScopeError('这一册属于单本系列，删除接口会同时移除系列目录。')
  if (keepBookId) {
    return api<void>(root + '/duplicates/' + encodeURIComponent(id) + '/file?' + new URLSearchParams({ keepBookId }), { method: 'DELETE' })
  }
  return api<void>('/api/v1/books/' + encodeURIComponent(id) + '/file', { method: 'DELETE' })
}
