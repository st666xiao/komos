import { shallowRef } from 'vue'
import { api, ApiError } from './client'
import { loadNovelFeatures, novelFeaturesLoaded, pluginsEnabled } from './novel'
import type { SourceChapter } from '../lib/plugins'

const root = '/api/rr/v1'
const pluginsPath = root + '/admin/plugins'
const reposPath = root + '/admin/plugin-repos'
const sourcesPath = root + '/sources'
const subpath = (base: string, id: string) => base + '/' + encodeURIComponent(id)
const sourcePath = (id: string) => subpath(sourcesPath, id)

export type PluginAccess = 'admin' | 'all'
export interface LoginField { id: string; label: string; secret?: boolean }
export interface PluginManifest {
  id: string
  name: string
  version: string
  kind: 'source' | 'service'
  description?: string
  author?: string
  license?: string
  adult?: boolean
  wasm?: { size: number; sha256: string }
  permissions?: { domains: string[]; insecureHttp?: boolean; storage?: boolean; secrets?: boolean }
  limits?: { memoryMb?: number; callSecs?: number; requests?: number }
  login?: { fields: LoginField[] }
  service?: { routes: { method: string; path: string; access: 'user' | 'admin' }[] }
}
interface PluginUpdate { version: string; manifest: PluginManifest; widened: string[] }
export interface InstalledPlugin {
  id: string
  name: string
  kind: 'source' | 'service'
  enabled: boolean
  access: PluginAccess
  builtin?: boolean
  version?: string
  adult?: boolean
  manifest?: PluginManifest
  update?: PluginUpdate | null
  repoId?: string | null
  lastUsedAt?: string | null
  failures?: number
  lastError?: string | null
  lastErrorAt?: string | null
}
export interface AvailablePlugin {
  id: string
  name: string
  version: string
  description: string
  repoId: string
  languages: string[]
  adult: boolean
  manifest: PluginManifest
}
export interface PluginCatalog {
  installed: InstalledPlugin[]
  available: AvailablePlugin[]
  secretsConfigured: boolean
  bytes: number
}
export interface PluginRepo {
  id: string
  name: string
  url: string
  publicKey: string
  checkedAt: string | null
  error: string | null
  pluginCount: number
}
export interface LocalFiles { manifest: File; wasm: File }
interface CheckedPlugin {
  manifest: PluginManifest
  previousVersion: string | null
  widened: string[]
  warnings: string[]
}

export async function getPluginCatalog(signal?: AbortSignal) {
  await loadNovelFeatures()
  if (!pluginsEnabled.value) throw new ApiError(404, 'plugins disabled')
  return api<PluginCatalog>(pluginsPath, { signal, cache: 'no-store' })
}
function localForm({ manifest, wasm }: LocalFiles) {
  const form = new FormData()
  form.set('manifest', manifest)
  form.set('wasm', wasm)
  return form
}
export function checkLocalPlugin(files: LocalFiles) {
  return api<CheckedPlugin>(pluginsPath + '/check', { method: 'POST', form: localForm(files) })
}
export function installLocalPlugin(files: LocalFiles, access: PluginAccess) {
  const form = localForm(files)
  form.set('consent', 'true')
  form.set('access', access)
  return api<InstalledPlugin>(pluginsPath, { method: 'POST', form })
}
export function installRepoPlugin(entry: AvailablePlugin, access: PluginAccess) {
  const { id, version, repoId: repo } = entry
  return api<InstalledPlugin>(pluginsPath, { method: 'POST', json: { id, version, repo, access, consent: true } })
}
export function upgradePlugin(id: string, version: string, consent: boolean) {
  return api<InstalledPlugin>(subpath(pluginsPath, id) + '/upgrade', { method: 'POST', json: { version, consent } })
}
export function changePlugin(id: string, json: { enabled?: boolean; access?: PluginAccess }) {
  return api<InstalledPlugin>(subpath(pluginsPath, id), { method: 'PATCH', json })
}
export function uninstallPlugin(id: string) {
  return api<void>(subpath(pluginsPath, id), { method: 'DELETE' })
}
export function testPlugin(id: string) {
  return api<{ count: number; elapsedMs: number }>(subpath(pluginsPath, id) + '/test', { method: 'POST' })
}
export function listPluginRepos(signal?: AbortSignal) {
  return api<PluginRepo[]>(reposPath, { signal, cache: 'no-store' })
}
export function addPluginRepo(url: string) {
  return api<PluginRepo>(reposPath, { method: 'POST', json: { url } })
}
export function refreshPluginRepo(id: string) {
  return api<PluginRepo>(subpath(reposPath, id) + '/refresh', { method: 'POST' })
}
export function removePluginRepo(id: string) {
  return api<void>(subpath(reposPath, id), { method: 'DELETE' })
}

export interface SourceInfo {
  id: string
  name: string
  adult: boolean
  languages: string[]
  requiresLogin: boolean
  loggedIn: boolean
  loginFields: LoginField[]
}
export interface SourceItem {
  id: string
  title: string
  subtitle: string | null
  cover: string | null
  saved?: boolean
}
export interface SourceDetail {
  item: SourceItem
  summary: string
  authors: string[]
  tags: string[]
  status: string | null
  direction: 'auto' | 'leftToRight' | 'rightToLeft' | 'vertical'
  url?: string | null
  saved?: boolean
}
export interface SourceChapterEntry extends SourceChapter { savedBookId?: string | null }
export interface SourcePosition {
  chapter: string
  page: number
  pages: number
}
export interface RecentSourceProgress extends SourcePosition {
  item: string
  itemTitle: string
  chapterTitle: string
  updatedAt: string
}
interface ItemProgress {
  latest: Omit<RecentSourceProgress, 'item'> | null
  chapters: (SourcePosition & { completed: boolean; updatedAt: string })[]
}
export interface WritableLibrary { id: string; name: string }
export interface SourceSaveJob {
  id: string
  plugin: string
  item: string
  chapter: string
  libraryId: string
  state: 'queued' | 'running' | 'done' | 'failed' | 'cancelled'
  done: number
  total: number
  error: string | null
  bookId: string | null
}

export const sources = shallowRef<SourceInfo[]>([])
let sourceRequest: { controller: AbortController; result: Promise<SourceInfo[]> } | undefined
let sourcesLoaded = false

export function resetSources() {
  sourceRequest?.controller.abort()
  sourceRequest = undefined
  sourcesLoaded = false
  sources.value = []
}

export function loadSources(refresh = false): Promise<SourceInfo[]> {
  if (sourceRequest && !refresh) return sourceRequest.result
  if (sourcesLoaded && !refresh) return Promise.resolve(sources.value)
  sourceRequest?.controller.abort()
  const controller = new AbortController()
  const result = loadNovelFeatures()
    .then(() => pluginsEnabled.value
      ? api<SourceInfo[]>(sourcesPath, { signal: controller.signal, cache: 'no-store' })
      : [])
    .catch(error => {
      if (error instanceof ApiError && error.status === 404) return []
      throw error
    })
    .then(list => {
      if (!controller.signal.aborted && novelFeaturesLoaded.value) {
        sources.value = list
        sourcesLoaded = true
      }
      return list
    }).finally(() => {
      if (sourceRequest?.controller === controller) sourceRequest = undefined
    })
  sourceRequest = { controller, result }
  return result
}

function sourceGet<T>(id: string, action: string, query: Record<string, string> | undefined, signal?: AbortSignal) {
  return api<T>(sourcePath(id) + '/' + action + (query ? '?' + new URLSearchParams(query) : ''), {
    signal, cache: 'no-store',
  })
}

export function sourceSections(id: string, signal?: AbortSignal) {
  return sourceGet<{ id: string; title: string }[]>(id, 'sections', undefined, signal)
}
export function sourceListing(id: string, lookup: { q: string } | { section: string }, page: number, signal?: AbortSignal) {
  const query: Record<string, string> = 'q' in lookup
    ? { q: lookup.q, page: String(page) }
    : { section: lookup.section, page: String(page) }
  return sourceGet<{ items: SourceItem[]; hasMore: boolean }>(id, 'q' in lookup ? 'search' : 'browse', query, signal)
}
export function sourceDetail(id: string, item: string, signal?: AbortSignal) {
  return sourceGet<SourceDetail>(id, 'item', { item }, signal)
}
export function sourceChapters(id: string, item: string, signal?: AbortSignal) {
  return sourceGet<SourceChapterEntry[]>(id, 'chapters', { item }, signal)
}
export function sourceRecent(id: string, signal?: AbortSignal) {
  return sourceGet<RecentSourceProgress[]>(id, 'progress', undefined, signal)
}
export function sourceCover(id: string, item: string) {
  return sourcePath(id) + '/cover?' + new URLSearchParams({ item })
}
export function sourceProgress(id: string, item: string, signal?: AbortSignal) {
  return sourceGet<ItemProgress>(id, 'progress', { item }, signal)
}
export function writeSourceProgress(id: string, json: Omit<RecentSourceProgress, 'updatedAt'>) {
  return api<void>(sourcePath(id) + '/progress', { method: 'PUT', keepalive: true, json })
}
export function sourcePages(id: string, item: string, chapter: string, signal?: AbortSignal) {
  return api<{ session: string; pages: { number: number }[] }>(sourcePath(id) + '/pages', {
    method: 'POST', json: { item, chapter }, signal,
  })
}
export function sourceImage(id: string, session: string, page: number) {
  return sourcePath(id) + '/image/' + encodeURIComponent(session) + '/' + page
}
export function loginSource(id: string, fields: Record<string, string>) {
  return api<void>(sourcePath(id) + '/login', { method: 'POST', json: { fields } })
}
export function logoutSource(id: string) {
  return api<void>(sourcePath(id) + '/login', { method: 'DELETE' })
}
export function writableLibraries(signal?: AbortSignal) {
  return api<WritableLibrary[]>(sourcesPath + '/writable-libraries', { signal, cache: 'no-store' })
}
export function saveSourceChapters(id: string, libraryId: string, item: string, chapters: string[]) {
  return api<SourceSaveJob[]>(sourcePath(id) + '/save', { method: 'POST', json: { libraryId, item, chapters } })
}
export function sourceSaveJobs(signal?: AbortSignal) {
  return api<SourceSaveJob[]>(sourcesPath + '/saves', { signal, cache: 'no-store' })
}
export function removeSourceSave(id: string) {
  return api<void>(subpath(sourcesPath + '/saves', id), { method: 'DELETE' })
}
