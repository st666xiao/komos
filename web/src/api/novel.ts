import { ref } from 'vue'
import { api } from './client'

export interface NovelFeatures {
  novelEnabled: boolean
  pluginsEnabled?: boolean
}

export interface NovelSourceSummary {
  id: string
  sourceUrl: string
  name: string
  group: string
  enabled: boolean
  customOrder: number
  lastUpdateTime: number
  needsJs: boolean
  needsLogin: boolean
  needsBrowser: boolean
  missingJavaApis: string[]
  checkCategory: 'ready' | 'limited' | 'invalid'
  checkIssues: unknown[]
  lastTestStatus: string | null
  lastTestMs: number | null
  lastTestDetail: unknown | null
  lastTestedAt: string | null
  loggedIn: boolean
}

export interface NovelSourcesResponse {
  items: NovelSourceSummary[]
  groups: string[]
}

export interface NovelImportPreviewItem {
  index: number
  sourceUrl: string | null
  name: string | null
  group: string | null
  lastUpdateTime: number
  category: 'ready' | 'limited' | 'invalid'
  duplicate: boolean
  existingUpdatedAt: number | null
  needsJs: boolean
  needsLogin: boolean
  needsBrowser: boolean
  missingJavaApis: string[]
  ruleCompileFailures: unknown[]
  importError: string | null
}

export interface NovelImportPreviewResponse {
  previewId: string
  counts: {
    ready: number
    limited: number
    invalid: number
    duplicates: number
  }
  items: NovelImportPreviewItem[]
}

export interface NovelImportConfirmResponse {
  imported: number
  updated: number
  skipped: number
  failed: number
  sources: NovelSourceSummary[]
}

export interface NovelSourceTestResponse {
  id: string
  status: 'ok' | 'failed'
  elapsedMs: number
  steps: {
    keyword?: string
    search?: { ok: boolean; elapsedMs: number; count?: number; message?: string }
    bookInfo?: { ok: boolean; elapsedMs: number; message?: string }
    toc?: { ok: boolean; elapsedMs: number; count?: number; message?: string }
    content?: { ok: boolean; elapsedMs: number; message?: string }
  }
}

export interface NovelTestAllStatus {
  running: boolean
  total: number
  completed: number
  passed: number
  failed: number
  currentSourceName: string | null
}

export interface NovelLoginUiField {
  name: string
  type: string
  action?: string | null
}

export interface NovelLoginUiResponse {
  sourceId: string
  name: string
  loginUrl: string | null
  fields: NovelLoginUiField[]
}

export interface NovelLoginStatusResponse {
  sourceId: string
  needsLogin: boolean
  loggedIn: boolean
  hasCookies: boolean
}

export interface NovelVerificationItem {
  requestId: string
  sourceUrl: string
  sourceDomain: string
  imageUrl: string
  imageDataUrl: string
  createdAt: string
  expiresAt: string
}

export interface NovelSearchHitSource {
  sourceId: string
  sourceName: string
  sourceUrl: string
  bookUrl: string
  lastChapter: string | null
  elapsedMs: number
}

export interface NovelSearchResult {
  mergeKey: string
  name: string
  author: string
  coverUrl: string | null
  intro: string | null
  kind: string | null
  wordCount: string | null
  bestSourceId: string
  sources: NovelSearchHitSource[]
}

export interface NovelSearchStartEvent {
  searchId: string
  totalSources: number
  skippedNeedLogin: Array<{ id: string; name: string; sourceUrl: string }>
}

export interface NovelSearchErrorEvent {
  sourceId: string
  sourceName: string
  reason: string
  timeout: boolean
}

export interface NovelSearchDoneEvent {
  searchId: string
  totalResults: number
  completedSources: number
  stopped: boolean
  unfinishedSources?: number
  timedOutSources?: number
}

export interface NovelExploreSource {
  id: string
  name: string
  group: string
  enabled: boolean
  needsLogin: boolean
  loggedIn: boolean
  lastTestStatus: string | null
}

export interface NovelExploreKind {
  title: string
  url?: string | null
  type?: string | null
  action?: string | null
  chars?: Array<string | null> | null
  default?: string | null
  viewName?: string | null
  style?: Record<string, unknown> | null
}

export interface NovelExploreBook {
  name: string
  author: string
  bookUrl: string
  origin?: string | null
  coverUrl?: string | null
  intro?: string | null
  kind?: string | null
  lastChapter?: string | null
  updateTime?: string | null
  wordCount?: string | null
}

export interface NovelReadProgress {
  bookId?: string
  chapterIndex: number
  chapterTitle: string
  chapterOffset: number
  updatedAt: string | null
}

export interface NovelBook {
  id: string
  kind: 'network' | 'local_txt'
  sourceUrl: string | null
  sourceName: string
  bookUrl: string
  tocUrl: string | null
  localEncoding: string | null
  title: string
  author: string
  coverUrl: string | null
  intro: string | null
  tags: string[]
  wordCount: string | null
  latestChapterTitle: string | null
  totalChapters: number
  unreadNewChapters: number
  cachedCount: number
  progress: NovelReadProgress | null
  addedAt: string
  updatedAt: string
  lastCheckedAt: string | null
}

export interface NovelTocItem {
  index: number
  title: string
  volumeName: string | null
  isVolume: boolean
  isVip: boolean
  isPay: boolean
  isCached: boolean
  readState: 'read' | 'current' | 'unread'
}

export interface NovelTocResponse {
  bookId: string
  totalChapters: number
  currentChapterIndex: number | null
  items: NovelTocItem[]
}

export interface NovelChapterContent {
  bookId: string
  chapterIndex: number
  title: string
  content: string
  fromCache: boolean
  purifyRemovedCount: number
  prevChapterIndex: number | null
  nextChapterIndex: number | null
}

export interface NovelSwapCandidate {
  sourceId: string
  sourceName: string
  sourceUrl: string
  bookUrl?: string
  latestChapter?: string | null
  elapsedMs?: number
  /** false when the hit had no author to compare, so it may be a different book. */
  authorMatched?: boolean
  titleMatch?: 'exact' | 'loose'
  sourceTitle?: string
  titleBracketStripped?: boolean
  needsLogin: boolean
  loggedIn: boolean
  isCurrent: boolean
}

export interface NovelChapterFromSourceResponse {
  title: string
  content: string
  purifyRemovedCount: number
  sourceId: string
  sourceName: string
  matchedBy?: 'title' | 'index'
}

export interface NovelPurifyRule {
  id: string
  name: string
  pattern: string
  replacement: string
  isRegex: boolean
  scopeType: 'global' | 'source' | 'book'
  scopeTarget: string
  enabled: boolean
  sortOrder: number
  originSourceUrl: string | null
  createdAt: string
  updatedAt: string
}

export interface NovelCacheAheadStatus {
  running: boolean
  total: number
  completed: number
  failed: number
}

export const novelEnabled = ref(false)
export const pluginsEnabled = ref(false)
export const novelFeaturesLoaded = ref(false)
let featureLoadPromise: Promise<boolean> | null = null

export async function loadNovelFeatures(force = false): Promise<boolean> {
  if (featureLoadPromise) return featureLoadPromise
  if (novelFeaturesLoaded.value && !force) return novelEnabled.value
  const request = api<NovelFeatures>('/api/rr/v1/features', { handleUnauthorized: false, cache: 'no-store' })
    .then(data => {
      if (featureLoadPromise === request) {
        novelEnabled.value = Boolean(data?.novelEnabled)
        pluginsEnabled.value = Boolean(data?.pluginsEnabled)
        novelFeaturesLoaded.value = true
      }
      return novelEnabled.value
    })
    .catch(() => novelEnabled.value)
    .finally(() => {
      if (featureLoadPromise === request) featureLoadPromise = null
    })
  featureLoadPromise = request
  return request
}

export function resetNovelFeatures() {
  novelEnabled.value = false
  pluginsEnabled.value = false
  novelFeaturesLoaded.value = false
  featureLoadPromise = null
}

export function listNovelSources(
  params?: { group?: string; status?: 'all' | 'usable' | 'attention' | 'disabled'; q?: string },
  signal?: AbortSignal,
) {
  const qs = new URLSearchParams()
  if (params?.group) qs.set('group', params.group)
  if (params?.status) qs.set('status', params.status)
  if (params?.q) qs.set('q', params.q)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  return api<NovelSourcesResponse>(`/api/rr/v1/novel/sources${suffix}`, { signal })
}

export function previewNovelImport(input: { json?: string; url?: string; file?: File }, signal?: AbortSignal) {
  if (input.file) {
    const form = new FormData()
    form.append('file', input.file)
    return api<NovelImportPreviewResponse>('/api/rr/v1/novel/sources/import/preview', {
      method: 'POST',
      form,
      signal,
    })
  }
  return api<NovelImportPreviewResponse>('/api/rr/v1/novel/sources/import/preview', {
    method: 'POST',
    json: { json: input.json, url: input.url },
    signal,
  })
}

export function confirmNovelImport(body: {
  previewId?: string
  json?: string
  group?: string
  duplicateStrategy: 'overwrite' | 'keep_existing'
  testAfterImport: boolean
}) {
  return api<NovelImportConfirmResponse>('/api/rr/v1/novel/sources/import/confirm', {
    method: 'POST',
    json: body,
  })
}

export function updateNovelSource(id: string, patch: { enabled?: boolean; group?: string; customOrder?: number }) {
  return api<{ source: NovelSourceSummary }>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    json: patch,
  })
}

export function reorderNovelSources(ids: string[]) {
  return api<{ updated: number }>('/api/rr/v1/novel/sources/order', {
    method: 'PUT',
    json: { ids },
  })
}

export function deleteNovelSource(id: string) {
  return api<void>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  })
}

export function testNovelSource(id: string, keyword?: string) {
  return api<NovelSourceTestResponse>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}/test`, {
    method: 'POST',
    json: keyword ? { keyword } : {},
  })
}

export function startTestAllNovelSources(keyword?: string) {
  return api<{ started: boolean; total: number }>('/api/rr/v1/novel/sources/test-all', {
    method: 'POST',
    json: keyword ? { keyword } : {},
  })
}

export function getTestAllNovelSourcesStatus(signal?: AbortSignal) {
  return api<NovelTestAllStatus>('/api/rr/v1/novel/sources/test-all/status', { signal })
}

export function getNovelSourceLoginUi(id: string, signal?: AbortSignal) {
  return api<NovelLoginUiResponse>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}/login-ui`, { signal })
}

export function loginNovelSource(id: string, values: Record<string, string>) {
  return api<{ loggedIn: boolean; message?: string | null }>(
    `/api/rr/v1/novel/sources/${encodeURIComponent(id)}/login`,
    { method: 'POST', json: { values } },
  )
}

export function getNovelSourceLoginStatus(id: string, signal?: AbortSignal) {
  return api<NovelLoginStatusResponse>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}/login-status`, { signal })
}

export function logoutNovelSource(id: string) {
  return api<{ loggedIn: boolean }>(`/api/rr/v1/novel/sources/${encodeURIComponent(id)}/logout`, {
    method: 'POST',
  })
}

export function listNovelVerifications(signal?: AbortSignal) {
  return api<{ items: NovelVerificationItem[] }>('/api/rr/v1/novel/verifications', { signal })
}

export function submitNovelVerification(requestId: string, code: string) {
  return api<{ ok: boolean }>(`/api/rr/v1/novel/verifications/${encodeURIComponent(requestId)}`, {
    method: 'POST',
    json: { code },
  })
}

export function cancelNovelVerification(requestId: string) {
  return api<{ ok: boolean }>(`/api/rr/v1/novel/verifications/${encodeURIComponent(requestId)}`, {
    method: 'DELETE',
  })
}

export function openNovelSearchStream(
  params: { q: string; group?: string; exact?: boolean; byAuthor?: boolean; page?: number },
  handlers: {
    onStart?: (data: NovelSearchStartEvent) => void
    onResult?: (data: NovelSearchResult) => void
    onSourceError?: (data: NovelSearchErrorEvent) => void
    onDone?: (data: NovelSearchDoneEvent) => void
    onStreamError?: () => void
  },
) {
  const qs = new URLSearchParams({ q: params.q })
  if (params.group) qs.set('group', params.group)
  if (params.exact) qs.set('exact', 'true')
  if (params.byAuthor) qs.set('byAuthor', 'true')
  if (params.page && params.page > 1) qs.set('page', String(params.page))

  const source = new EventSource(`/api/rr/v1/novel/search?${qs.toString()}`, { withCredentials: true })
  let finished = false
  const parse = <T>(ev: MessageEvent<string>, fn?: (data: T) => void) => {
    if (!fn) return
    try {
      fn(JSON.parse(ev.data) as T)
    } catch {
      // ignore malformed event frames
    }
  }
  source.addEventListener('start', ev => parse(ev as MessageEvent<string>, handlers.onStart))
  source.addEventListener('result', ev => parse(ev as MessageEvent<string>, handlers.onResult))
  source.addEventListener('source_error', ev => parse(ev as MessageEvent<string>, handlers.onSourceError))
  source.addEventListener('done', ev => {
    finished = true
    parse(ev as MessageEvent<string>, handlers.onDone)
    source.close()
  })
  source.onerror = () => {
    if (!finished) handlers.onStreamError?.()
    source.close()
  }
  return () => {
    finished = true
    source.close()
  }
}

export function stopNovelSearch(searchId: string) {
  return api<{ stopped: boolean }>(`/api/rr/v1/novel/search/${encodeURIComponent(searchId)}/stop`, {
    method: 'POST',
  })
}

export function listExploreSources(signal?: AbortSignal) {
  return api<{ items: NovelExploreSource[] }>('/api/rr/v1/novel/explore/sources', { signal })
}

export function listExploreKinds(sourceId: string, signal?: AbortSignal) {
  return api<{ sourceId: string; kinds: NovelExploreKind[] }>(
    `/api/rr/v1/novel/explore/${encodeURIComponent(sourceId)}/kinds`,
    { signal },
  )
}

export function listExploreBooks(sourceId: string, url: string, page = 1, signal?: AbortSignal) {
  const qs = new URLSearchParams({ url, page: String(page) })
  return api<{ items: NovelExploreBook[] }>(
    `/api/rr/v1/novel/explore/${encodeURIComponent(sourceId)}/books?${qs.toString()}`,
    { signal },
  )
}

export function listNovelShelf(sort: 'recent' | 'updated' | 'title' = 'recent', signal?: AbortSignal) {
  return api<{ items: NovelBook[] }>(`/api/rr/v1/novel/shelf?sort=${sort}`, { signal })
}

export function addNovelToShelf(body: {
  sourceId?: string
  sourceUrl?: string
  bookUrl: string
  name?: string
  author?: string
  coverUrl?: string | null
  intro?: string | null
}) {
  return api<{ book: NovelBook }>('/api/rr/v1/novel/shelf', {
    method: 'POST',
    json: body,
  })
}

export function removeNovelFromShelf(bookId: string) {
  return api<void>(`/api/rr/v1/novel/shelf/${encodeURIComponent(bookId)}`, {
    method: 'DELETE',
  })
}

export function checkNovelShelfUpdates() {
  return api<{
    updatedBooks: Array<{ bookId: string; title: string; newChapters: number; unreadNewChapters: number; latestChapterTitle: string | null }>
    updatedCount: number
  }>('/api/rr/v1/novel/shelf/check-updates', { method: 'POST' })
}

export function uploadLocalTxt(file: File, options?: { title?: string; author?: string }) {
  const form = new FormData()
  form.append('file', file)
  if (options?.title?.trim()) form.append('title', options.title.trim())
  if (options?.author?.trim()) form.append('author', options.author.trim())
  return api<{ book: NovelBook; encoding: string; totalChapters: number }>('/api/rr/v1/novel/local-txt', {
    method: 'POST',
    form,
  })
}

export function getNovelBook(bookId: string, signal?: AbortSignal) {
  return api<{ book: NovelBook }>(`/api/rr/v1/novel/books/${encodeURIComponent(bookId)}`, { signal })
}

export function getNovelToc(bookId: string, options?: { refresh?: boolean; order?: 'asc' | 'desc' }, signal?: AbortSignal) {
  const qs = new URLSearchParams()
  if (options?.refresh) qs.set('refresh', 'true')
  if (options?.order) qs.set('order', options.order)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  return api<NovelTocResponse>(`/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/toc${suffix}`, { signal })
}

export function getNovelChapter(bookId: string, chapterIndex: number, refresh = false, signal?: AbortSignal) {
  const suffix = refresh ? '?refresh=true' : ''
  return api<NovelChapterContent>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/chapters/${chapterIndex}${suffix}`,
    { signal },
  )
}

export function getNovelChapterFromSource(
  bookId: string,
  chapterIndex: number,
  body: { sourceId?: string; sourceUrl?: string; bookUrl?: string; chapterUrl?: string },
  signal?: AbortSignal,
) {
  return api<NovelChapterFromSourceResponse>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/chapters/${chapterIndex}/from-source`,
    { method: 'POST', json: body, signal },
  )
}

export function listNovelPurifyRules(
  params?: { scopeType?: 'global' | 'source' | 'book'; scopeTarget?: string },
  signal?: AbortSignal,
) {
  const qs = new URLSearchParams()
  if (params?.scopeType) qs.set('scopeType', params.scopeType)
  if (params?.scopeTarget) qs.set('scopeTarget', params.scopeTarget)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  return api<{ items: NovelPurifyRule[] }>(`/api/rr/v1/novel/purify-rules${suffix}`, { signal })
}

export function createNovelPurifyRule(body: {
  name: string
  pattern: string
  replacement?: string
  isRegex?: boolean
  scopeType: 'global' | 'source' | 'book'
  scopeTarget?: string
  enabled?: boolean
  sortOrder?: number
}) {
  return api<{ rule: NovelPurifyRule }>('/api/rr/v1/novel/purify-rules', {
    method: 'POST',
    json: body,
  })
}

export function updateNovelPurifyRule(
  id: string,
  patch: Partial<{
    name: string
    pattern: string
    replacement: string
    isRegex: boolean
    scopeType: 'global' | 'source' | 'book'
    scopeTarget: string
    enabled: boolean
    sortOrder: number
  }>,
) {
  return api<{ rule: NovelPurifyRule }>(`/api/rr/v1/novel/purify-rules/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    json: patch,
  })
}

export function deleteNovelPurifyRule(id: string) {
  return api<void>(`/api/rr/v1/novel/purify-rules/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  })
}

export type TocCheckVerdict = 'ok' | 'warn' | 'mismatch' | 'unknown'
export type TocCheckFailure = 'fetch' | 'empty'

export interface TocCheck {
  verdict: TocCheckVerdict
  currentChapters: number
  candidateChapters: number
  currentChapterFound: boolean
  titleOverlap: number | null
  reasons: string[]
  failure?: TocCheckFailure
}

export interface NovelSwapCheckResponse {
  tocCheck: TocCheck
  candidateChapters: number
  matchedBy: 'title' | 'index'
  newChapterIndex: number
  newChapterTitle: string
}

export interface NovelSwapCandidatesStartEvent {
  bookId: string
  currentSourceUrl: string | null
  totalSources: number
}

export interface NovelSwapCandidatesDoneEvent {
  bookId: string
  totalCandidates: number
  completedSources: number
  unfinishedSources: number
  timedOutSources: number
  stopped: boolean
}

export function getNovelSwapCandidates(bookId: string, signal?: AbortSignal) {
  return api<{
    bookId: string
    currentSourceUrl: string | null
    candidates: NovelSwapCandidate[]
    unfinishedSources?: number
  }>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/swap-candidates`,
    { signal },
  )
}

export function openNovelSwapCandidatesStream(
  bookId: string,
  handlers: {
    onStart?: (data: NovelSwapCandidatesStartEvent) => void
    onCandidate?: (data: NovelSwapCandidate) => void
    onDone?: (data: NovelSwapCandidatesDoneEvent) => void
    onStreamError?: () => void
  },
) {
  const source = new EventSource(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/swap-candidates/stream`,
    { withCredentials: true },
  )
  let finished = false
  const parse = <T>(ev: MessageEvent<string>, fn?: (data: T) => void) => {
    if (!fn) return
    try {
      fn(JSON.parse(ev.data) as T)
    } catch {
      // ignore malformed event frames
    }
  }
  source.addEventListener('start', ev => parse(ev as MessageEvent<string>, handlers.onStart))
  source.addEventListener('candidate', ev => parse(ev as MessageEvent<string>, handlers.onCandidate))
  source.addEventListener('done', ev => {
    finished = true
    parse(ev as MessageEvent<string>, handlers.onDone)
    source.close()
  })
  source.onerror = () => {
    if (!finished) handlers.onStreamError?.()
    source.close()
  }
  return () => {
    finished = true
    source.close()
  }
}

export function checkNovelSwap(
  bookId: string,
  body: { sourceId?: string; sourceUrl?: string; bookUrl: string },
  signal?: AbortSignal,
) {
  return api<NovelSwapCheckResponse>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/swap-check`,
    { method: 'POST', json: body, signal },
  )
}

export function swapNovelSource(
  bookId: string,
  body: { sourceId?: string; sourceUrl?: string; bookUrl: string; force?: boolean },
) {
  return api<{
    book: NovelBook
    matchedBy: string
    newChapterIndex: number
    newChapterTitle: string
    tocCheck?: TocCheck
  }>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/swap-source`,
    { method: 'POST', json: body },
  )
}

export function getNovelProgress(bookId: string, signal?: AbortSignal) {
  return api<NovelReadProgress>(`/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/progress`, { signal })
}

export function putNovelProgress(
  bookId: string,
  body: { chapterIndex: number; chapterTitle?: string; chapterOffset?: number },
  keepalive = false,
) {
  return api<NovelReadProgress>(`/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/progress`, {
    method: 'PUT',
    json: body,
    keepalive,
  })
}

export function startNovelCacheAhead(bookId: string, body?: { fromIndex?: number; count?: number }) {
  return api<{ started: boolean; fromIndex: number; count: number }>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/cache-ahead`,
    { method: 'POST', json: body ?? { count: 50 } },
  )
}

export function getNovelCacheAheadStatus(bookId: string, signal?: AbortSignal) {
  return api<NovelCacheAheadStatus>(
    `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/cache-ahead/status`,
    { signal },
  )
}

export function novelExportTxtUrl(bookId: string) {
  return `/api/rr/v1/novel/books/${encodeURIComponent(bookId)}/export.txt`
}
