import type { LibraryScan } from './sse'
import { api } from './client'
import type { Book } from './books'
import type { LibraryKind, LibraryKindEvidence, ResolvedLibraryKind } from './doujin'
import type { Library } from './libraries'
import type { CatalogPage } from './pagination'
import { getSeries, listSeries } from './series'
import type { User } from './users'

const segment = encodeURIComponent

export interface ManagedLibrary extends Library {
  allowFileWrites: boolean
  lastScanAt: string | null
  scan?: LibraryScan | null
  lastScanStatus: 'SUCCESS' | 'INCOMPLETE' | 'FAILED' | null
  seriesCover: string
  hashKoreader: boolean
  scanInterval: string
  scanDirectoryExclusions?: string[]
  scanForceModifiedTime?: boolean
  scanRequireMarker?: boolean
  emptyTrashAfterScan?: boolean
  oneshotsDirectory: string | null
  importComicInfoBook: boolean
  importComicInfoSeries: boolean
  importComicInfoCollection: boolean
  importComicInfoReadList: boolean
  importComicInfoSeriesAppendVolume: boolean
  importEpubBook: boolean
  importEpubSeries: boolean
  importMylarSeries: boolean
  importBarcodeIsbn: boolean
  importLocalArtwork: boolean
  repairExtensions: boolean
  convertToCbz: boolean
  rrKind?: LibraryKind
  resolvedKind?: ResolvedLibraryKind
  kindEvidence?: LibraryKindEvidence
}

export function listManagedLibraries(signal?: AbortSignal) {
  return api<ManagedLibrary[]>('/api/rr/v1/libraries', { signal, cache: 'no-store' })
}

export function libraryDetails(id: string, signal?: AbortSignal) {
  return api<ManagedLibrary>('/api/rr/v1/libraries/' + segment(id), { signal, cache: 'no-store' })
}

export function saveLibrary(fields: Partial<ManagedLibrary>, id?: string) {
  return api<Library | void>(id ? '/api/rr/v1/libraries/' + segment(id) : '/api/rr/v1/libraries', {
    method: id ? 'PATCH' : 'POST', json: fields,
  })
}

export function setLibraryWrites(id: string, allowFileWrites: boolean) {
  return api<void>('/api/rr/v1/libraries/' + segment(id) + '/file-writes', {
    method: 'PATCH', json: { allowFileWrites },
  })
}

export function deleteLibrary(id: string) {
  return api<void>('/api/v1/libraries/' + segment(id), { method: 'DELETE' })
}

export const libraryJobs = {
  scan: 'scan', deep: 'scan?deep=true', analyze: 'analyze',
  metadata: 'metadata/refresh', trash: 'empty-trash', filenames: 'reparse-filenames',
} as const

export function submitLibraryJob(id: string, job: keyof typeof libraryJobs) {
  const base = job === 'filenames' ? '/api/rr/v1/libraries/' : '/api/v1/libraries/'
  return api<void>(base + segment(id) + '/' + libraryJobs[job], { method: 'POST' })
}

export function rebuildAllThumbnails() {
  return api<void>('/api/v1/books/thumbnails?for_bigger_result_only=false', { method: 'PUT' })
}

export function failedBooks(page = 0, size = 20, signal?: AbortSignal) {
  return api<CatalogPage<Book>>(
    '/api/v1/books?media_status=ERROR&media_status=UNSUPPORTED&deleted=false&size=' + size + '&page=' + page,
    { signal, cache: 'no-store' },
  )
}

export interface ManagedUser extends User { disabled?: boolean }
export interface UserPolicy {
  roles: string[]
  sharedLibraries: { all: boolean; libraryIds: string[] }
  labelsAllow: string[]
  labelsExclude: string[]
  ageRestriction: User['ageRestriction'] | null
}

export function adminUsers(signal?: AbortSignal) {
  return api<ManagedUser[]>('/api/rr/v1/admin/users', { signal, cache: 'no-store' })
}

export async function listSeriesForPolicy(signal: AbortSignal) {
  const size = 100
  const [catalog, hidden] = await Promise.all([
    allPages(page => listSeries(new URLSearchParams({ size: String(size), page: String(page), deleted: 'false' }), signal)),
    allPages(async page => {
      const result = await api<{ content: { seriesId: string }[]; totalElements: number }>(
        '/api/rr/v1/search?hidden=true&size=' + size + '&page=' + page, { signal },
      )
      return { ...result, totalPages: Math.ceil(result.totalElements / size) }
    }),
  ])
  const listed = new Set(catalog.map(series => series.id))
  // Komga discovery hides the administrator's personal selections. Include those
  // series in the permissions preview via the direct, content-scoped endpoint.
  const missing = [...new Set(hidden.map(row => row.seriesId))].filter(id => !listed.has(id))
  for (let start = 0; start < missing.length; start += 6) {
    const rows = await Promise.all(missing.slice(start, start + 6).map(id => getSeries(id, signal)))
    catalog.push(...rows.filter(series => !series.deleted))
  }
  return catalog
}

export function saveUser(policy: UserPolicy, account: { id: string } | { email: string; password: string }) {
  return 'id' in account
    ? api<void>('/api/v2/users/' + segment(account.id), { method: 'PATCH', json: policy })
    : api<ManagedUser>('/api/v2/users', { method: 'POST', json: { ...policy, ...account } })
}

export function setUserDisabled(id: string, disabled: boolean) {
  return api<void>('/api/rr/v1/admin/users/' + segment(id) + '/disabled', {
    method: 'PATCH', json: { disabled },
  })
}

export function changeUserEmail(id: string, email: string) {
  return api<void>('/api/rr/v1/admin/users/' + segment(id) + '/email', { method: 'PATCH', json: { email } })
}

export function deleteUser(id: string) {
  return api<void>('/api/rr/v1/admin/users/' + segment(id), { method: 'DELETE' })
}

export function resetUserPassword(id: string, password: string) {
  return api<void>('/api/v2/users/' + segment(id) + '/password', { method: 'PATCH', json: { password } })
}

export interface HashGroup { hash: string; size: number | null; matchCount: number; action?: string }
export interface HashMatch { bookId: string; url: string; pageNumber: number; fileName: string; fileSize: number; mediaType: string }
export type HashTab = 'unknown' | 'DELETE_AUTO' | 'DELETE_MANUAL' | 'IGNORE'
const hashes = '/api/v1/page-hashes'

export function hashGroups(tab: HashTab, page = 0, size = 12, signal?: AbortSignal) {
  const path = tab === 'unknown' ? hashes + '/unknown?' : hashes + '?action=' + tab + '&'
  return api<CatalogPage<HashGroup>>(path + 'sort=matchCount,desc&size=' + size + '&page=' + page, { signal, cache: 'no-store' })
}

export function hashMatches(hash: string, page: number, signal?: AbortSignal, size = 100) {
  return api<CatalogPage<HashMatch>>(hashes + '/' + segment(hash) + '?size=' + size + '&page=' + page, { signal, cache: 'no-store' })
}

export function hashThumbnail(hash: string, unknown: boolean) {
  return hashes + (unknown ? '/unknown/' : '/') + segment(hash) + '/thumbnail?resize=150'
}

export function markHash(group: HashGroup, action: Exclude<HashTab, 'unknown'>) {
  return api<void>(hashes, { method: 'PUT', json: { hash: group.hash, size: group.size, action } })
}

export function deleteHashMatch(hash: string, match: HashMatch) {
  return api<void>(hashes + '/' + segment(hash) + '/delete-match', { method: 'POST', json: match })
}

export interface TransientBook {
  id: string
  name: string
  url: string
  size: string
  status: string
  mediaType: string
  pages: { number: number }[]
  comment: string
  seriesId: string | null
}

export function findImports(path: string, signal?: AbortSignal) {
  return api<TransientBook[]>('/api/v1/transient-books', { method: 'POST', json: { path }, signal })
}

export function previewImport(id: string, signal?: AbortSignal) {
  return api<TransientBook>('/api/v1/transient-books/' + segment(id) + '/analyze', { method: 'POST', signal })
}

export function importImage(id: string, page: number) {
  return '/api/v1/transient-books/' + segment(id) + '/pages/' + page + '?resize=160'
}

export function importBooks(copyMode: 'COPY' | 'MOVE', books: { sourceFile: string; seriesId: string; upgradeBookId?: string }[]) {
  return api<void>('/api/v1/books/import', { method: 'POST', json: { copyMode, books } })
}

export function importIntoNewSeries(copyMode: 'COPY' | 'MOVE', libraryId: string, name: string, sourceFile: string) {
  return api<{ seriesId: string }>('/api/rr/v1/libraries/' + segment(libraryId) + '/import-series', {
    method: 'POST', json: { copyMode, name, books: [{ sourceFile }] },
  })
}

export interface HistoryEvent {
  id: string
  timestamp: string
  type: string
  bookId: string | null
  seriesId: string | null
  properties: Record<string, string>
}

export function historyEvents(page: number, signal?: AbortSignal) {
  return api<CatalogPage<HistoryEvent>>('/api/v1/history?size=20&sort=timestamp,desc&page=' + page, { signal, cache: 'no-store' })
}

export interface TaskItem {
  key: string
  type: string
  status: 'RUNNING' | 'QUEUED'
  cancellable: boolean
  deep: boolean
  priority: number
  targetType: 'LIBRARY' | 'BOOK' | 'SERIES' | 'SYSTEM'
  targetId: string | null
  targetName: string | null
  enqueuedAt: string
  startedAt: string | null
  attempts: number
  progress: { current: number; total: number } | null
}

export function listTasks(signal?: AbortSignal) {
  return api<TaskItem[]>('/api/rr/v1/tasks', { signal, cache: 'no-store' })
}

export function cancelTask(key: string) {
  return api<void>('/api/rr/v1/tasks/' + segment(key), { method: 'DELETE' })
}

export function clearTasks() {
  return api<number>('/api/v1/tasks', { method: 'DELETE' })
}

interface SettingSource<T> { configurationSource: T | null; databaseSource: T | null; effectiveValue: T | null }
export interface ServerSettings {
  // Older servers omit this field. File actions require an explicit true.
  allowFileWrites?: boolean
  deleteEmptyCollections: boolean
  deleteEmptyReadLists: boolean
  rememberMeDurationDays: number
  thumbnailSize: string
  taskPoolSize: number
  serverPort: SettingSource<number>
  serverContextPath: SettingSource<string>
  koboProxy: boolean
  koboPort?: number
  kepubifyPath: SettingSource<string>
  maxUploadFileSizeBytes: number
  nextUiAsDefault: boolean
}

export function readSettings(signal?: AbortSignal) {
  return api<ServerSettings>('/api/v1/settings', { signal, cache: 'no-store' })
}

export interface StartupSettings { publicUrl: string | null; oauth2AccountCreation: boolean }

export function readStartupSettings(signal?: AbortSignal) {
  return api<StartupSettings>('/api/rr/v1/admin/startup-settings', { signal, cache: 'no-store' })
}

export function updateSettings(fields: Record<string, boolean | number | string | null>) {
  return api<void>('/api/v1/settings', { method: 'PATCH', json: fields })
}

export interface Announcement { id: string; title: string; content?: string; date?: string; read?: boolean }

export function announcements(signal?: AbortSignal) {
  return api<Announcement[]>('/api/v1/announcements', { signal })
}

export function acknowledgeAnnouncements(ids: string[]) {
  return api<void>('/api/v1/announcements', { method: 'PUT', json: ids })
}

export async function allPages<T>(load: (page: number) => Promise<CatalogPage<T>>) {
  const rows: T[] = []
  for (let page = 0; ; page++) {
    const result = await load(page)
    rows.push(...result.content)
    if (page + 1 >= result.totalPages) return rows
  }
}
