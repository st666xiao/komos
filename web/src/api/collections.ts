import { api } from './client'
import type { CatalogPage } from './pagination'
import type { Series } from './series'

export interface Collection {
  id: string
  name: string
  ordered: boolean
  seriesIds: string[]
  filtered?: boolean
}

export function collectionThumbnail(id: string) {
  return `/api/v1/collections/${encodeURIComponent(id)}/thumbnail`
}

export function listCollections(page: number, signal?: AbortSignal, library?: string) {
  const query = new URLSearchParams({ page: String(page), size: '24', sort: 'name,asc' })
  if (library) query.set('library_id', library)
  return api<CatalogPage<Collection>>(`/api/v1/collections?${query}`, {
    signal,
    cache: 'no-store',
  })
}

export function listAllCollections(signal?: AbortSignal) {
  return api<CatalogPage<Collection>>('/api/v1/collections?unpaged=true&sort=name,asc', {
    signal,
    cache: 'no-store',
  })
}

export function getCollection(id: string, signal?: AbortSignal) {
  return api<Collection>(`/api/v1/collections/${encodeURIComponent(id)}`, {
    signal,
    cache: 'no-store',
  })
}

export function collectionSeries(id: string, page: number, signal?: AbortSignal) {
  return api<CatalogPage<Series>>(
    `/api/v1/collections/${encodeURIComponent(id)}/series?page=${page}&size=24&deleted=false`,
    { signal, cache: 'no-store' },
  )
}

export function allCollectionSeries(id: string, signal?: AbortSignal) {
  return api<CatalogPage<Series>>(
    `/api/v1/collections/${encodeURIComponent(id)}/series?unpaged=true&deleted=false`,
    { signal, cache: 'no-store' },
  )
}

export function containingCollections(seriesId: string, signal?: AbortSignal) {
  return api<Collection[]>(`/api/v1/series/${encodeURIComponent(seriesId)}/collections`, {
    signal,
    cache: 'no-store',
  })
}

export function createCollection(payload: { name: string; ordered: boolean; seriesIds: string[] }) {
  return api<Collection>('/api/v1/collections', { method: 'POST', json: payload })
}

export function updateCollection(
  id: string,
  payload: { name?: string; ordered?: boolean; seriesIds?: string[] },
) {
  return api<void>(`/api/v1/collections/${encodeURIComponent(id)}`, { method: 'PATCH', json: payload })
}

export function deleteCollection(id: string) {
  return api<void>(`/api/v1/collections/${encodeURIComponent(id)}`, { method: 'DELETE' })
}
