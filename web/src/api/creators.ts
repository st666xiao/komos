import { api } from './client'
import type { Book } from './books'
import type { CatalogPage } from './pagination'
import type { Series } from './series'

export type CreatorKind = 'author' | 'circle'

export interface CreatorInitial {
  key: string
  label: string
  count: number
}

export interface ProfileSummary {
  hasProfile: boolean
  avatarUrl: string | null
}

export interface CreatorLink {
  label: string
  url: string
}

export interface CreatorProfile {
  kind: CreatorKind
  name: string
  hasProfile: boolean
  bio: string | null
  bioSource: string | null
  bioSourceDetail: string | null
  bioUpdatedAt: string | null
  links: CreatorLink[]
  linksSource: string | null
  linksSourceDetail: string | null
  linksUpdatedAt: string | null
  avatarUrl: string | null
  avatarSource: string | null
  avatarSourceDetail: string | null
  avatarUpdatedAt: string | null
  ehtagTag: string | null
  ehtagBindSource: string | null
  pixivUserId: string | null
  pixivLastError: string | null
}

export interface CreatorProfileUpdate {
  bio?: string | null
  links?: CreatorLink[]
  source?: string
  updatedAt?: string
}

export interface ProfileCandidate {
  tag: string
  name: string
  intro: string
  links: CreatorLink[]
  avatarUrl: string | null
  hasAvatar: boolean
  reasons: string[]
  sharedCircles: string[]
  hasPixiv: boolean
  hasX: boolean
}

export interface CandidatesResponse {
  kind: CreatorKind
  name: string
  alreadyBound: boolean
  candidates: ProfileCandidate[]
}

export interface MissingCreatorItem {
  name: string
  booksCount: number
  seriesCount: number
  aliases: string[]
}

export interface EhTagStatus {
  syncedAt: string | null
  version: string
  entriesCount: number
  lastError: string | null
}

export interface EhTagSyncSummary {
  version: string
  entriesCount: number
  boundProfiles: number
}

export interface ProfileReloadSummary {
  loaded: number
  skipped: number
}

export interface AuthorSummary {
  name: string
  aliases: string[]
  booksCount: number
  seriesCount: number
  latestDate: string | null
  coverBookIds: string[]
  coverSeriesIds: string[]
  primaryCircle: string | null
  profile?: ProfileSummary
}

export interface CircleSummary {
  name: string
  aliases: string[]
  booksCount: number
  seriesCount: number
  latestDate: string | null
  coverBookIds: string[]
  coverSeriesIds: string[]
  members: string[]
  membersCount: number
  profile?: ProfileSummary
}

export interface CreatorPage<T> extends CatalogPage<T> {
  initials: CreatorInitial[]
}

export interface AuthorCircleStat {
  name: string | null
  booksCount: number
}

export interface CircleMemberStat {
  name: string
  booksCount: number
}

export interface AuthorDetail {
  name: string
  aliases: string[]
  booksCount: number
  seriesCount: number
  readBooksCount: number
  unreadBooksCount: number
  latestDate: string | null
  coverBookIds: string[]
  firstUnreadBookId: string | null
  firstUnreadBookPage: number | null
  circles: AuthorCircleStat[]
  profile?: ProfileSummary
}

export interface CircleDetail {
  name: string
  aliases: string[]
  booksCount: number
  seriesCount: number
  authorsCount: number
  readBooksCount: number
  unreadBooksCount: number
  latestEvent: string | null
  latestDate: string | null
  coverBookIds: string[]
  firstUnreadBookId: string | null
  firstUnreadBookPage: number | null
  members: CircleMemberStat[]
  profile?: ProfileSummary
}

export interface CreatorSeries extends Series {
  event: string | null
}

export interface CreatorBook extends Book {
  event: string | null
  publisher: string | null
}

export interface AliasSuggestion {
  name: string
  booksCount: number
  reasons: string[]
  sharedCircle: boolean
  defaultChecked: boolean
}

export interface AliasSuggestionsResponse {
  kind: CreatorKind
  canonical: string
  booksCount: number
  aliases: string[]
  suggestions: AliasSuggestion[]
}

export function listAuthors(query: URLSearchParams, signal?: AbortSignal) {
  return api<CreatorPage<AuthorSummary>>(`/api/rr/v1/authors?${query}`, { signal })
}

export function listCircles(query: URLSearchParams, signal?: AbortSignal) {
  return api<CreatorPage<CircleSummary>>(`/api/rr/v1/circles?${query}`, { signal })
}

export function getAuthorDetail(name: string, libraryId?: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ name })
  if (libraryId && libraryId !== 'all') query.set('library_id', libraryId)
  return api<AuthorDetail>(`/api/rr/v1/authors/detail?${query}`, { signal })
}

export function getCircleDetail(name: string, libraryId?: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ name })
  if (libraryId && libraryId !== 'all') query.set('library_id', libraryId)
  return api<CircleDetail>(`/api/rr/v1/circles/detail?${query}`, { signal })
}

export function listAuthorSeries(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<CreatorSeries>>(`/api/rr/v1/authors/series?${query}`, { signal })
}

export function listAuthorBooks(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<CreatorBook>>(`/api/rr/v1/authors/books?${query}`, { signal })
}

export function listCircleSeries(query: URLSearchParams, signal?: AbortSignal) {
  return api<CatalogPage<CreatorSeries>>(`/api/rr/v1/circles/series?${query}`, { signal })
}

export function getAliasSuggestions(kind: CreatorKind, name: string, libraryId?: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ kind, name })
  if (libraryId && libraryId !== 'all') query.set('library_id', libraryId)
  return api<AliasSuggestionsResponse>(`/api/rr/v1/creator-aliases/suggestions?${query}`, { signal })
}

export function createCreatorAlias(kind: CreatorKind, alias: string, canonical: string) {
  return api<{ kind: CreatorKind; alias: string; canonical: string }>('/api/rr/v1/creator-aliases', {
    method: 'POST',
    json: { kind, alias, canonical },
  })
}

export function deleteCreatorAlias(kind: CreatorKind, alias: string) {
  const query = new URLSearchParams({ kind, alias })
  return api<void>(`/api/rr/v1/creator-aliases?${query}`, { method: 'DELETE' })
}

export function getCreatorProfile(kind: CreatorKind, name: string, signal?: AbortSignal) {
  return api<CreatorProfile>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}`,
    { signal },
  )
}

export function updateCreatorProfile(
  kind: CreatorKind,
  name: string,
  payload: CreatorProfileUpdate,
) {
  return api<CreatorProfile>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}`,
    { method: 'PUT', json: payload },
  )
}

export function uploadCreatorAvatar(kind: CreatorKind, name: string, file: File) {
  const form = new FormData()
  form.append('file', file)
  return api<CreatorProfile>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}/avatar`,
    { method: 'PUT', form },
  )
}

export function deleteCreatorProfile(kind: CreatorKind, name: string) {
  return api<void>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}`,
    { method: 'DELETE' },
  )
}

export function refreshCreatorProfile(kind: CreatorKind, name: string) {
  return api<CreatorProfile>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}/refresh`,
    { method: 'POST' },
  )
}

export function getProfileCandidates(kind: CreatorKind, name: string, signal?: AbortSignal) {
  return api<CandidatesResponse>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}/candidates`,
    { signal },
  )
}

export function acceptProfileCandidate(kind: CreatorKind, name: string, tag: string) {
  return api<CreatorProfile>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}/candidates/${encodeURIComponent(tag)}/accept`,
    { method: 'POST' },
  )
}

export function rejectProfileCandidate(kind: CreatorKind, name: string, tag: string) {
  return api<void>(
    `/api/rr/v1/creator-profiles/${kind}/${encodeURIComponent(name)}/candidates/${encodeURIComponent(tag)}/reject`,
    { method: 'POST' },
  )
}

export function listMissingProfiles(
  kind: CreatorKind,
  query: URLSearchParams,
  signal?: AbortSignal,
) {
  const params = new URLSearchParams(query)
  params.set('kind', kind)
  params.set('format', 'json')
  return api<CatalogPage<MissingCreatorItem>>(
    `/api/rr/v1/creator-profiles/missing?${params}`,
    { signal },
  )
}

export function missingProfilesTextUrl(kind: CreatorKind, libraryId?: string) {
  const params = new URLSearchParams({
    kind,
    format: 'text',
    unpaged: 'true',
  })
  if (libraryId && libraryId !== 'all') params.set('library_id', libraryId)
  return `/api/rr/v1/creator-profiles/missing?${params}`
}

export async function getMissingProfilesText(
  kind: CreatorKind,
  libraryId?: string,
  signal?: AbortSignal,
): Promise<string> {
  const response = await fetch(missingProfilesTextUrl(kind, libraryId), {
    credentials: 'same-origin',
    signal,
  })
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`)
  }
  return response.text()
}

export function getEhTagStatus(signal?: AbortSignal) {
  return api<EhTagStatus>('/api/rr/v1/creator-profiles/ehtag/status', { signal })
}

export function syncEhTag() {
  return api<EhTagSyncSummary>('/api/rr/v1/creator-profiles/ehtag/sync', { method: 'POST' })
}

export function reloadCreatorProfiles() {
  return api<ProfileReloadSummary>('/api/rr/v1/creator-profiles/reload', { method: 'POST' })
}
