import { api } from './client'
import type { Library } from './libraries'

export type LibraryKind = 'normal' | 'doujin' | 'auto'
export type ResolvedLibraryKind = 'normal' | 'doujin'

export interface LibraryKindEvidence {
  totalBooks: number
  matchedBooks: number
  ratio: number
  threshold: number
  reason: string
}

export interface RrLibrary extends Library {
  rrKind: LibraryKind
  resolvedKind: ResolvedLibraryKind
  kindEvidence: LibraryKindEvidence
}

export interface BlockedTag {
  namespace: string
  value: string
}

export interface DoujinParodyItem {
  value: string
  nameZh: string
}

export interface DoujinBookCard {
  id: string
  seriesId: string
  libraryId: string
  title: string
  originalFilename: string
  event: string | null
  eventKey: string | null
  eventKind: string | null
  eventLabel: string | null
  circles: string[]
  authors: string[]
  parodies: DoujinParodyItem[]
  language: string | null
  languageZh: string | null
  translators: string[]
  flags: string[]
  pageCount: number
  readStatus: 'UNREAD' | 'IN_PROGRESS' | 'READ'
  hasReadProgress?: boolean
  releaseDate: string | null
  rating: number | null
  createdAt: string
  isTankoubon: boolean
}

export interface DoujinBooksPage {
  content: DoujinBookCard[]
  totalElements: number
  totalPages: number
  number: number
  size: number
  first: boolean
  last: boolean
  numberOfElements: number
  empty: boolean
  blockedCount: number
  blockedTagsActive: boolean
  blockedTagsCount: number
}

export interface DoujinCircleGroup {
  circle: string
  bookCount: number
  books: DoujinBookCard[]
}

export interface DoujinBooksGroupedPage {
  groupedBy: 'circle'
  groups: DoujinCircleGroup[]
  totalGroups: number
  totalElements: number
  totalPages: number
  number: number
  size: number
  blockedCount: number
  blockedTagsActive: boolean
  blockedTagsCount: number
}

export interface DoujinFacetItem {
  value: string
  nameZh?: string | null
  count: number
  totalCount: number
}

export interface DoujinEventFacet {
  value: string
  key: string
  kind: string
  label: string
  sortOrder: number
  count: number
  totalCount: number
}

export interface DoujinFacets {
  parodies: DoujinFacetItem[]
  characters: DoujinFacetItem[]
  circles: DoujinFacetItem[]
  authors: DoujinFacetItem[]
  eventKinds: DoujinFacetItem[]
  languages: DoujinFacetItem[]
  translators: DoujinFacetItem[]
  flags: DoujinFacetItem[]
  readStatuses: DoujinFacetItem[]
  tags: Record<string, DoujinFacetItem[]>
  events: DoujinEventFacet[]
  pageRange: { min: number | null; max: number | null }
  totalBooks: number
  unfilteredBooks: number
  blockedCount: number
  blockedTagsActive: boolean
  blockedTagsCount: number
}

export interface ParsedDoujinFilters {
  parody: string[]
  excludeParody: string[]
  character: string[]
  excludeCharacter: string[]
  group: string[]
  excludeGroup: string[]
  artist: string[]
  excludeArtist: string[]
  event: string[]
  excludeEvent: string[]
  eventFrom: string | null
  eventTo: string | null
  language: string[]
  excludeLanguage: string[]
  translator: string[]
  excludeTranslator: string[]
  tag: string[]
  excludeTag: string[]
  flag: string[]
  excludeFlag: string[]
  minPages: number | null
  maxPages: number | null
  readStatus: 'UNREAD' | 'IN_PROGRESS' | 'READ' | '' | null
  text: string[]
  excludeText: string[]
}

export interface DoujinParsedQuery {
  raw: string
  canonicalQuery: string
  terms: {
    raw: string
    namespace: string
    value: string
    canonicalValue: string
    displayZh: string
    negated: boolean
  }[]
  filters: ParsedDoujinFilters
}

export type DoujinBrowseKind = 'parodies' | 'events' | 'translators'

export interface DoujinBrowseListItem {
  name: string
  nameZh: string
  key?: string | null
  kind?: string | null
  label?: string | null
  sortOrder?: number | null
  bookCount: number
  circleCount: number
  latestEvent: string | null
  latestEventKey: string | null
  latestEventLabel: string | null
  coverBookIds: string[]
  topCircles: string[]
}

export interface DoujinBrowseListPage {
  kind: DoujinBrowseKind
  content: DoujinBrowseListItem[]
  totalElements: number
  totalPages: number
  number: number
  size: number
  blockedCount: number
  blockedTagsActive: boolean
  blockedTagsCount: number
}

export interface DoujinBrowseSection {
  key: string
  label: string
  bookCount: number
  books: DoujinBookCard[]
}

export interface DoujinBrowseDetail {
  kind: DoujinBrowseKind
  name: string
  nameZh: string
  bookCount: number
  circleCount: number
  latestEvent: string | null
  latestEventKey: string | null
  latestEventLabel: string | null
  groupBy: 'event' | 'circle' | 'character'
  blockedCount: number
  blockedTagsActive: boolean
  blockedTagsCount: number
  events: { value: string; key: string; label: string; count: number }[]
  topCharacters: { value: string; nameZh: string; count: number }[]
  sections: DoujinBrowseSection[]
}

export interface DoujinBookDetailTag {
  value: string
  nameZh: string
  libraryCount: number
  blocked: boolean
}

export interface DoujinBookDetailTagGroup {
  namespace: string
  label: string
  tags: DoujinBookDetailTag[]
}

export interface DoujinOtherLanguage {
  id: string
  title: string
  language: string | null
  languageZh: string | null
  translators: string[]
  event: string | null
  pageCount: number
}

export interface DoujinRelatedBucket {
  totalCount: number
  books: DoujinBookCard[]
}

export interface DoujinBookDetailData {
  bookId: string
  seriesId: string
  libraryId: string
  title: string
  originalFilename: string
  pageCount: number
  kind: 'doujinshi' | 'tankoubon' | 'anthology'
  isTankoubon: boolean
  tankoubon: {
    kind: string
    publisher: string | null
    publisherBookCount: number
    releaseDate: string | null
    isbn: string | null
  } | null
  parsed: {
    event: string | null
    eventKey: string | null
    eventKind: string | null
    eventLabel: string | null
    parody: string | null
    parodyZh: string | null
    parodies: DoujinParodyItem[]
    language: string | null
    languageZh: string | null
    translators: string[]
    flags: string[]
    circles: string[]
    authors: string[]
  }
  tagGroups: DoujinBookDetailTagGroup[]
  otherLanguages: DoujinOtherLanguage[]
  related: {
    sameCircle: DoujinRelatedBucket
    sameParody: DoujinRelatedBucket
    sameCharacter: DoujinRelatedBucket
  }
  ext: {
    ehGid: number | null
    ehToken: string | null
    ehUrl: string | null
    category: string | null
    posted: string | null
    rating: number | null
  } | null
}

const enc = encodeURIComponent

export function listRrLibraries(signal?: AbortSignal) {
  return api<RrLibrary[]>('/api/rr/v1/libraries', { signal, cache: 'no-store' })
}

export function getRrLibrary(id: string, signal?: AbortSignal) {
  return api<RrLibrary>(`/api/rr/v1/libraries/${enc(id)}`, { signal, cache: 'no-store' })
}

export function setLibraryKind(id: string, rrKind: LibraryKind) {
  return api<void>(`/api/rr/v1/libraries/${enc(id)}/kind`, { method: 'PATCH', json: { rrKind } })
}

export function parseDoujinQuery(q: string, signal?: AbortSignal) {
  return api<DoujinParsedQuery>('/api/rr/v1/doujin/parse-query?' + new URLSearchParams({ q }), {
    signal,
    cache: 'no-store',
  })
}

export function listDoujinBooks(query: URLSearchParams, signal?: AbortSignal) {
  return api<DoujinBooksPage>('/api/rr/v1/doujin/books?' + query.toString(), { signal, cache: 'no-store' })
}

export function listDoujinBooksGrouped(query: URLSearchParams, signal?: AbortSignal) {
  const next = new URLSearchParams(query)
  next.set('groupBy', 'circle')
  return api<DoujinBooksGroupedPage>('/api/rr/v1/doujin/books?' + next.toString(), { signal, cache: 'no-store' })
}

export function getDoujinFacets(query: URLSearchParams, signal?: AbortSignal) {
  return api<DoujinFacets>('/api/rr/v1/doujin/facets?' + query.toString(), { signal, cache: 'no-store' })
}

export function listDoujinBrowse(kind: DoujinBrowseKind, query: URLSearchParams, signal?: AbortSignal) {
  return api<DoujinBrowseListPage>(`/api/rr/v1/doujin/${kind}?` + query.toString(), { signal, cache: 'no-store' })
}

export function getDoujinBrowseDetail(kind: DoujinBrowseKind, name: string, query: URLSearchParams, signal?: AbortSignal) {
  const qs = query.toString()
  return api<DoujinBrowseDetail>(`/api/rr/v1/doujin/${kind}/${enc(name)}${qs ? '?' + qs : ''}`, {
    signal,
    cache: 'no-store',
  })
}

export function getBookDoujin(id: string, signal?: AbortSignal) {
  return api<DoujinBookDetailData>(`/api/rr/v1/books/${enc(id)}/doujin`, { signal, cache: 'no-store' })
}
