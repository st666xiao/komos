import type { Author } from './books'
import { api } from './client'
import type { CatalogPage } from './pagination'

export interface SeriesLink {
  label: string
  url: string
}

export interface SeriesAlternateTitle {
  label: string
  title: string
}

export interface Series {
  id: string
  libraryId: string
  name: string
  created: string
  lastModified?: string
  url: string
  booksCount: number
  booksReadCount: number
  booksUnreadCount: number
  booksInProgressCount: number
  oneshot: boolean
  deleted: boolean
  metadata: {
    status: string
    title: string
    titleSort: string
    summary: string
    readingDirection: string
    publisher: string
    ageRating: number | null
    language: string
    totalBookCount: number | null
    genres: string[]
    tags: string[]
    sharingLabels: string[]
    links: SeriesLink[]
    alternateTitles: SeriesAlternateTitle[]
    statusLock: boolean
    titleLock: boolean
    titleSortLock: boolean
    summaryLock: boolean
    readingDirectionLock: boolean
    publisherLock: boolean
    ageRatingLock: boolean
    languageLock: boolean
    totalBookCountLock: boolean
    genresLock: boolean
    tagsLock: boolean
    sharingLabelsLock: boolean
    linksLock: boolean
    alternateTitlesLock: boolean
  }
  booksMetadata: { authors: Author[]; tags: string[]; releaseDate: string | null; summary: string; summaryNumber?: string }
}

export function listSeries(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<Series>>(`/api/v1/series?${query}`, { signal })
}

export function seriesThumbnail(id: string) {
  return `/api/v1/series/${encodeURIComponent(id)}/thumbnail`
}

export function getSeries(id: string, signal?: AbortSignal) {
  return api<Series>(`/api/v1/series/${encodeURIComponent(id)}`, { signal })
}
