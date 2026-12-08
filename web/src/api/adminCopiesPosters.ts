import { api } from './client'
import type { CatalogPage } from './pagination'

export type DuplicateFileStatus = 'confirmed' | 'pending'

export interface DuplicateFileCopy {
  bookId: string
  libraryId: string
  libraryAllowFileWrites: boolean
  path: string
  createdAt: string
  pagesCount: number
  anyUserReadProgress: boolean
  readProgress: { page: number; completed: boolean; readDate: string | null } | null
  recommendedKeep: boolean
}

export interface DuplicateFileGroup {
  groupKey: string
  status: DuplicateFileStatus
  title: string
  fileSize: number
  copyCount: number
  extraBytes: number
  recommendedKeepBookId: string
  copies: DuplicateFileCopy[]
}

export function listDuplicateFiles(status: DuplicateFileStatus, page: number, signal?: AbortSignal) {
  const query = new URLSearchParams({ status, page: String(page) })
  return api<CatalogPage<DuplicateFileGroup>>(`/api/rr/v1/admin/duplicates?${query}`, { signal, cache: 'no-store' })
}

export type MissingPosterKind = 'book' | 'series'
export type MissingPosterReason = 'none' | 'failed' | 'blank'

export interface MissingPoster {
  kind: MissingPosterKind
  id: string
  title: string
  reason: MissingPosterReason
  error: string | null
  coverBookId: string | null
}

export function listMissingPosters(kind: MissingPosterKind, reason: MissingPosterReason | 'all', page: number, signal?: AbortSignal) {
  const query = new URLSearchParams({ kind, reason, page: String(page) })
  return api<CatalogPage<MissingPoster>>(`/api/rr/v1/admin/missing-posters?${query}`, { signal, cache: 'no-store' })
}

export function regenerateMissingPosters(bookId?: string) {
  return api<{ enqueuedCount: number }>('/api/rr/v1/admin/missing-posters/regenerate', {
    method: 'POST',
    json: bookId ? { bookId } : undefined,
  })
}
