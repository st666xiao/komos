import { bookThumbnail, fullPage, pageThumbnail } from './books'
import { api } from './client'

type Entity = 'books' | 'series'
type CoverEntity = Entity | 'readlists'

export interface CatalogThumbnail {
  id: string
  type: string
  selected: boolean
  mediaType: string
  fileSize: number
  width: number
  height: number
  bookId?: string
  seriesId?: string
}

export const COVER_UPLOAD_LIMIT_BYTES = 1024 * 1024

export function catalogAction(entity: Entity, id: string, action: 'analyze' | 'metadata/refresh') {
  return api<void>(`/api/v1/${entity}/${encodeURIComponent(id)}/${action}`, { method: 'POST' })
}

export function setRead(entity: Entity, id: string, read: boolean) {
  return api<void>(`/api/v1/${entity}/${encodeURIComponent(id)}/read-progress`, {
    method: !read ? 'DELETE' : entity === 'books' ? 'PATCH' : 'POST',
    json: read && entity === 'books' ? { completed: true } : undefined,
  })
}

export function editMetadata(entity: Entity, id: string, json: Record<string, unknown>) {
  return api<void>(`/api/v1/${entity}/${encodeURIComponent(id)}/metadata`, { method: 'PATCH', json })
}

export function editBooksMetadataBatch(patches: Record<string, Record<string, unknown>>) {
  return api<void>('/api/v1/books/metadata', { method: 'PATCH', json: patches })
}

export function listThumbnails(entity: CoverEntity, id: string, signal?: AbortSignal) {
  return api<CatalogThumbnail[]>(`/api/v1/${entity}/${encodeURIComponent(id)}/thumbnails`, {
    signal,
    cache: 'no-store',
  })
}

export function thumbnailImageUrl(entity: CoverEntity, id: string, thumbnailId: string) {
  return `/api/v1/${entity}/${encodeURIComponent(id)}/thumbnails/${encodeURIComponent(thumbnailId)}`
}

export function uploadThumbnail(entity: CoverEntity, id: string, file: File, selected = true) {
  const form = new FormData()
  form.append('file', file)
  return api<CatalogThumbnail>(`/api/v1/${entity}/${encodeURIComponent(id)}/thumbnails?selected=${selected}`, {
    method: 'POST',
    form,
  })
}

export function changeCover(entity: CoverEntity, id: string, file: File) {
  return uploadThumbnail(entity, id, file, true)
}

export function selectThumbnail(entity: CoverEntity, id: string, thumbnailId: string) {
  return api<void>(
    `/api/v1/${entity}/${encodeURIComponent(id)}/thumbnails/${encodeURIComponent(thumbnailId)}/selected`,
    { method: 'PUT' },
  )
}

export function deleteThumbnail(entity: Entity, id: string, thumbnailId: string) {
  return api<void>(
    `/api/v1/${entity}/${encodeURIComponent(id)}/thumbnails/${encodeURIComponent(thumbnailId)}`,
    { method: 'DELETE' },
  )
}

export function deleteSeriesFiles(id: string) {
  return api<void>(`/api/v1/series/${encodeURIComponent(id)}/file`, { method: 'DELETE' })
}

export function deleteBookFile(id: string) {
  return api<void>(`/api/v1/books/${encodeURIComponent(id)}/file`, { method: 'DELETE' })
}

export function getSeriesReaderCount(id: string, signal?: AbortSignal) {
  return api<{ readerCount: number }>(`/api/rr/v1/admin/series/${encodeURIComponent(id)}/readers`, {
    signal,
    cache: 'no-store',
  })
}

export async function listReferential(kind: 'tags' | 'genres' | 'sharing-labels', signal?: AbortSignal) {
  const page = await api<{ content: string[] }>(`/api/v2/${kind}?unpaged=true`, { signal })
  return page.content
}

export function listAuthorNames(signal?: AbortSignal) {
  return api<string[]>('/api/v1/authors/names', { signal })
}

function extensionForMime(mime: string) {
  if (mime.includes('png')) return 'png'
  if (mime.includes('webp')) return 'webp'
  if (mime.includes('gif')) return 'gif'
  return 'jpg'
}

export async function fetchPageAsCoverFile(bookId: string, page: number): Promise<File> {
  const fullUrl = fullPage(bookId, page) + '?contentNegotiation=false'
  try {
    const response = await fetch(fullUrl, { credentials: 'same-origin' })
    if (response.ok) {
      const blob = await response.blob()
      if (blob.size > 0 && blob.size <= COVER_UPLOAD_LIMIT_BYTES) {
        const type = blob.type || response.headers.get('content-type') || 'image/jpeg'
        return new File([blob], `page-${page}.${extensionForMime(type)}`, { type })
      }
    }
  } catch {
    // Fall back to thumbnail below when full page fails or exceeds 1 MiB.
  }
  const thumbResponse = await fetch(pageThumbnail(bookId, page), { credentials: 'same-origin' })
  if (!thumbResponse.ok) throw new Error('Failed to load page cover image')
  const blob = await thumbResponse.blob()
  const type = blob.type || thumbResponse.headers.get('content-type') || 'image/jpeg'
  return new File([blob], `page-${page}.${extensionForMime(type)}`, { type })
}

/** First page of a book as a cover; books without pages (text EPUB) use their own cover. */
export async function fetchBookAsCoverFile(bookId: string): Promise<File> {
  try {
    return await fetchPageAsCoverFile(bookId, 1)
  } catch {
    const response = await fetch(bookThumbnail(bookId), { credentials: 'same-origin' })
    if (!response.ok) throw new Error('Failed to load book cover image')
    const blob = await response.blob()
    const type = blob.type || 'image/jpeg'
    return new File([blob], `cover.${extensionForMime(type)}`, { type })
  }
}
