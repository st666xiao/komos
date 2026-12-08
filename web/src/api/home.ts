import { api } from './client'
import type { FinishedNextStatus, FollowingUnit } from '../lib/g7a'

export interface HomeFollowingItem {
  seriesId: string
  seriesTitle: string
  libraryId: string
  newCount: number
  unit: FollowingUnit
  firstNewBookId: string
  firstNewCreatedAt?: string
  firstNewNumber: string
  lastNewNumber: string
  latestNewAt: string
}

export interface HomeFollowingResponse {
  total: number
  days: number
  items: HomeFollowingItem[]
}

export interface HomeFinishedItem {
  bookId: string
  seriesId: string
  libraryId: string
  bookTitle: string
  seriesTitle: string
  bookNumber: string
  finishedAt: string
  nextStatus: FinishedNextStatus
  nextBookId: string | null
  nextBookNumber: string | null
}

export interface HomeFinishedResponse {
  total: number
  days: number
  items: HomeFinishedItem[]
}

export type HomeArtKind = 'wide' | 'page'

export interface HomeArtItem {
  bookId: string
  seriesId: string
  page: number
  width: number | null
  height: number | null
  isColor: boolean
  kind: HomeArtKind
}

export interface HomeArtResponse {
  lead: HomeArtItem | null
  pool: HomeArtItem[]
}

export function getHomeArt(
  params?: { day?: string; limit?: number },
  signal?: AbortSignal,
) {
  const query = new URLSearchParams()
  if (params?.day) query.set('day', params.day)
  if (params?.limit) query.set('limit', String(params.limit))
  const qs = query.toString()
  return api<HomeArtResponse>(`/api/rr/v1/home/art${qs ? `?${qs}` : ''}`, {
    signal,
    cache: 'no-store',
  })
}

export function getHomeFollowing(
  params?: { days?: number; limit?: number; libraryId?: string[] },
  signal?: AbortSignal,
) {
  const query = new URLSearchParams()
  if (params?.days) query.set('days', String(params.days))
  if (params?.limit) query.set('limit', String(params.limit))
  if (params?.libraryId?.length) query.set('library_id', params.libraryId.join(','))
  const qs = query.toString()
  return api<HomeFollowingResponse>(`/api/rr/v1/home/following${qs ? `?${qs}` : ''}`, {
    signal,
    cache: 'no-store',
  })
}

export function getHomeFinished(
  params?: { days?: number; limit?: number; libraryId?: string[] },
  signal?: AbortSignal,
) {
  const query = new URLSearchParams()
  if (params?.days) query.set('days', String(params.days))
  if (params?.limit) query.set('limit', String(params.limit))
  if (params?.libraryId?.length) query.set('library_id', params.libraryId.join(','))
  const qs = query.toString()
  return api<HomeFinishedResponse>(`/api/rr/v1/home/finished${qs ? `?${qs}` : ''}`, {
    signal,
    cache: 'no-store',
  })
}
