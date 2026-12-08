import { api } from './client'
import type { CatalogPage } from './pagination'
import type { Series } from './series'

export type FacetDimension =
  | 'seriesStatus' | 'publisher' | 'tag' | 'genre' | 'author' | 'language'
  | 'ageRating' | 'releaseYear' | 'format' | 'sharingLabel' | 'complete' | 'coverAnimation'
  | 'oneShot' | 'deleted' | 'mediaStatus' | 'libraryId'
export type FacetValue = string | null | { name: string; role: string }
export interface FacetOption { value: FacetValue; count?: number }
export interface SeriesFacets { facets: Partial<Record<FacetDimension, FacetOption[]>>; total: number }
export type SeriesCondition = Record<string, unknown>

export function seriesFacets(query: URLSearchParams, condition: SeriesCondition, signal: AbortSignal) {
  return api<SeriesFacets>(`/api/rr/v1/series/facets?${query}`, { method: 'POST', json: { condition }, signal })
}

export function listFilteredSeries(query: URLSearchParams, condition: SeriesCondition, signal: AbortSignal) {
  return api<CatalogPage<Series>>(`/api/rr/v1/series/list?${query}`, { method: 'POST', json: { condition }, signal })
}
