export const SERIES_STATUSES = ['ENDED', 'ONGOING', 'ABANDONED', 'HIATUS'] as const
export const READING_DIRECTIONS = ['LEFT_TO_RIGHT', 'RIGHT_TO_LEFT', 'VERTICAL', 'WEBTOON'] as const
export const AUTHOR_ROLES = [
  'writer',
  'penciller',
  'inker',
  'colorist',
  'letterer',
  'cover',
  'editor',
  'translator',
] as const

export interface LinkRow {
  label: string
  url: string
}

export interface AlternateTitleRow {
  label: string
  title: string
}

export interface AuthorRow {
  name: string
  role: string
}

export interface SeriesMetadataInput {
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
  sharingLabels?: string[]
  links: LinkRow[]
  alternateTitles: AlternateTitleRow[]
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

export interface SeriesDraft {
  title: string
  titleLock: boolean
  titleSort: string
  titleSortLock: boolean
  summary: string
  summaryLock: boolean
  status: string
  statusLock: boolean
  readingDirection: string
  readingDirectionLock: boolean
  publisher: string
  publisherLock: boolean
  language: string
  languageLock: boolean
  ageRating: string
  ageRatingLock: boolean
  totalBookCount: string
  totalBookCountLock: boolean
  alternateTitles: AlternateTitleRow[]
  alternateTitlesLock: boolean
  genres: string[]
  genresLock: boolean
  tags: string[]
  tagsLock: boolean
  links: LinkRow[]
  linksLock: boolean
  sharingLabels: string[]
  sharingLabelsLock: boolean
}

export interface BookMetadataInput {
  title: string
  summary: string
  number: string
  numberSort: number
  releaseDate: string | null
  isbn: string
  authors: AuthorRow[]
  tags: string[]
  links: LinkRow[]
  titleLock: boolean
  summaryLock: boolean
  numberLock: boolean
  numberSortLock: boolean
  releaseDateLock: boolean
  authorsLock: boolean
  tagsLock: boolean
  isbnLock: boolean
  linksLock: boolean
}

export interface BookDraft {
  title: string
  titleLock: boolean
  number: string
  numberLock: boolean
  numberSort: string
  numberSortLock: boolean
  summary: string
  summaryLock: boolean
  releaseDate: string
  releaseDateLock: boolean
  isbn: string
  isbnLock: boolean
  authors: AuthorRow[]
  authorsLock: boolean
  tags: string[]
  tagsLock: boolean
  links: LinkRow[]
  linksLock: boolean
}

export function createSeriesDraft(meta: SeriesMetadataInput): SeriesDraft {
  return {
    title: meta.title ?? '',
    titleLock: Boolean(meta.titleLock),
    titleSort: meta.titleSort ?? '',
    titleSortLock: Boolean(meta.titleSortLock),
    summary: meta.summary ?? '',
    summaryLock: Boolean(meta.summaryLock),
    status: meta.status || 'ONGOING',
    statusLock: Boolean(meta.statusLock),
    readingDirection: meta.readingDirection ?? '',
    readingDirectionLock: Boolean(meta.readingDirectionLock),
    publisher: meta.publisher ?? '',
    publisherLock: Boolean(meta.publisherLock),
    language: meta.language ?? '',
    languageLock: Boolean(meta.languageLock),
    ageRating: meta.ageRating === null || meta.ageRating === undefined ? '' : String(meta.ageRating),
    ageRatingLock: Boolean(meta.ageRatingLock),
    totalBookCount:
      meta.totalBookCount === null || meta.totalBookCount === undefined ? '' : String(meta.totalBookCount),
    totalBookCountLock: Boolean(meta.totalBookCountLock),
    alternateTitles: (meta.alternateTitles ?? []).map(item => ({ label: item.label ?? '', title: item.title ?? '' })),
    alternateTitlesLock: Boolean(meta.alternateTitlesLock),
    genres: [...(meta.genres ?? [])],
    genresLock: Boolean(meta.genresLock),
    tags: [...(meta.tags ?? [])],
    tagsLock: Boolean(meta.tagsLock),
    links: (meta.links ?? []).map(item => ({ label: item.label ?? '', url: item.url ?? '' })),
    linksLock: Boolean(meta.linksLock),
    sharingLabels: [...(meta.sharingLabels ?? [])],
    sharingLabelsLock: Boolean(meta.sharingLabelsLock),
  }
}

export function createBookDraft(meta: BookMetadataInput): BookDraft {
  return {
    title: meta.title ?? '',
    titleLock: Boolean(meta.titleLock),
    number: meta.number ?? '',
    numberLock: Boolean(meta.numberLock),
    numberSort: meta.numberSort === null || meta.numberSort === undefined ? '0' : String(meta.numberSort),
    numberSortLock: Boolean(meta.numberSortLock),
    summary: meta.summary ?? '',
    summaryLock: Boolean(meta.summaryLock),
    releaseDate: meta.releaseDate ?? '',
    releaseDateLock: Boolean(meta.releaseDateLock),
    isbn: meta.isbn ?? '',
    isbnLock: Boolean(meta.isbnLock),
    authors: (meta.authors ?? []).map(item => ({ name: item.name ?? '', role: item.role || 'writer' })),
    authorsLock: Boolean(meta.authorsLock),
    tags: [...(meta.tags ?? [])],
    tagsLock: Boolean(meta.tagsLock),
    links: (meta.links ?? []).map(item => ({ label: item.label ?? '', url: item.url ?? '' })),
    linksLock: Boolean(meta.linksLock),
  }
}

export function isValidHttpUrl(value: string): boolean {
  const trimmed = value.trim()
  if (!trimmed || /\s/.test(trimmed)) return false
  try {
    const parsed = new URL(trimmed)
    return parsed.protocol === 'http:' || parsed.protocol === 'https:'
  } catch {
    return false
  }
}

export function isValidIsoDate(value: string): boolean {
  const trimmed = value.trim()
  if (!trimmed) return true
  const match = trimmed.match(/^(\d{4})-(\d{2})-(\d{2})$/)
  if (!match) return false
  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  if (month < 1 || month > 12 || day < 1 || day > 31) return false
  const date = new Date(Date.UTC(year, month - 1, day))
  return (
    date.getUTCFullYear() === year
    && date.getUTCMonth() === month - 1
    && date.getUTCDate() === day
  )
}

export function isValidIsbn13(value: string): boolean {
  const trimmed = value.trim()
  if (!trimmed) return true
  const digits = trimmed.replace(/[-\s]/g, '')
  if (!/^\d{13}$/.test(digits)) return false
  let sum = 0
  for (let i = 0; i < 12; i += 1) {
    sum += Number(digits[i]) * (i % 2 === 0 ? 1 : 3)
  }
  const check = (10 - (sum % 10)) % 10
  return check === Number(digits[12])
}

export function isValidLanguageTag(value: string): boolean {
  const trimmed = value.trim()
  if (!trimmed) return true
  if (!/^[a-zA-Z]{2}(?:-[a-zA-Z0-9]{2,8})*$/.test(trimmed)) return false
  try {
    const locale = new Intl.Locale(trimmed)
    return /^[a-z]{2}$/i.test(locale.language)
  } catch {
    return false
  }
}

export function validateSeriesDraft(draft: SeriesDraft): Record<string, string> {
  const errors: Record<string, string> = {}
  if (!draft.title.trim()) errors.title = '标题不能为空'
  if (!draft.titleSort.trim()) errors.titleSort = '排序标题不能为空'
  if (draft.language.trim() && !isValidLanguageTag(draft.language)) {
    errors.language = '请输入有效的 BCP-47 语言代码（如 zh-Hans、ja、en）'
  }
  if (draft.ageRating.trim()) {
    if (!/^\d+$/.test(draft.ageRating.trim())) {
      errors.ageRating = '年龄分级必须是大于或等于 0 的整数数字'
    }
  }
  if (draft.totalBookCount.trim()) {
    if (!/^\d+$/.test(draft.totalBookCount.trim()) || Number(draft.totalBookCount.trim()) < 1) {
      errors.totalBookCount = '总册数必须是大于或等于 1 的整数数字'
    }
  }
  draft.alternateTitles.forEach((row, index) => {
    if (!row.label.trim() || !row.title.trim()) {
      errors[`alternateTitles.${index}`] = '请填写标签和标题'
    }
  })
  draft.links.forEach((row, index) => {
    if (!row.label.trim()) {
      errors[`links.${index}`] = '链接标签不能为空'
    } else if (!isValidHttpUrl(row.url)) {
      errors[`links.${index}`] = '链接地址必须以 http:// 或 https:// 开头'
    }
  })
  return errors
}

export function validateBookDraft(draft: BookDraft): Record<string, string> {
  const errors: Record<string, string> = {}
  if (!draft.title.trim()) errors.title = '标题不能为空'
  if (!draft.number.trim()) errors.number = '编号不能为空'
  const sortRaw = draft.numberSort.trim()
  const sortNum = Number(sortRaw)
  if (!sortRaw || !Number.isFinite(sortNum)) {
    errors.numberSort = '排序编号必须是有效数字'
  }
  if (!isValidIsoDate(draft.releaseDate)) {
    errors.releaseDate = '发行日格式须为 YYYY-MM-DD'
  }
  if (!isValidIsbn13(draft.isbn)) {
    errors.isbn = '请输入有效的 13 位 ISBN'
  }
  draft.authors.forEach((row, index) => {
    if (!row.name.trim() || !row.role.trim()) {
      errors[`authors.${index}`] = '请填写作者角色和姓名'
    }
  })
  draft.links.forEach((row, index) => {
    if (!row.label.trim()) {
      errors[`links.${index}`] = '链接标签不能为空'
    } else if (!isValidHttpUrl(row.url)) {
      errors[`links.${index}`] = '链接地址必须以 http:// 或 https:// 开头'
    }
  })
  return errors
}

function normalizeSet(values: string[]): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of values) {
    const normalized = item.trim().toLowerCase()
    if (!normalized || seen.has(normalized)) continue
    seen.add(normalized)
    out.push(normalized)
  }
  return out.sort()
}

function normalizeLinks(rows: LinkRow[]): LinkRow[] {
  return rows.map(row => ({ label: row.label.trim(), url: row.url.trim() }))
}

function normalizeAlternateTitles(rows: AlternateTitleRow[]): AlternateTitleRow[] {
  return rows.map(row => ({ label: row.label.trim(), title: row.title.trim() }))
}

function normalizeAuthors(rows: AuthorRow[]): AuthorRow[] {
  return rows.map(row => ({ name: row.name.trim(), role: row.role.trim().toLowerCase() }))
}

function sameJson(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b)
}

export type SeriesTabId = 'basic' | 'alternateTitles' | 'tags' | 'links' | 'sharing' | 'poster'
export type BookTabId = 'basic' | 'authors' | 'tags' | 'links' | 'poster'

export interface ChangeSummary<Tab extends string> {
  patch: Record<string, unknown>
  changedFields: Set<string>
  tabCounts: Record<Tab, number>
  totalCount: number
}

export function getSeriesChanges(initial: SeriesDraft, draft: SeriesDraft): ChangeSummary<SeriesTabId> {
  const patch: Record<string, unknown> = {}
  const changedFields = new Set<string>()
  const tabCounts: Record<SeriesTabId, number> = {
    basic: 0,
    alternateTitles: 0,
    tags: 0,
    links: 0,
    sharing: 0,
    poster: 0,
  }

  function track(
    key: string,
    tab: SeriesTabId,
    changedValue: boolean,
    lockValue: boolean,
    initialLock: boolean,
    serialized: unknown,
  ) {
    const lockChanged = lockValue !== initialLock
    if (!changedValue && !lockChanged) return
    changedFields.add(key)
    tabCounts[tab] += 1
    patch[`${key}Lock`] = lockValue
    if (changedValue) patch[key] = serialized
  }

  track('title', 'basic', draft.title.trim() !== initial.title.trim(), draft.titleLock, initial.titleLock, draft.title.trim())
  track('titleSort', 'basic', draft.titleSort.trim() !== initial.titleSort.trim(), draft.titleSortLock, initial.titleSortLock, draft.titleSort.trim())
  track('summary', 'basic', draft.summary.trim() !== initial.summary.trim(), draft.summaryLock, initial.summaryLock, draft.summary.trim())
  track('status', 'basic', draft.status !== initial.status, draft.statusLock, initial.statusLock, draft.status)
  track(
    'readingDirection',
    'basic',
    draft.readingDirection !== initial.readingDirection,
    draft.readingDirectionLock,
    initial.readingDirectionLock,
    draft.readingDirection || null,
  )
  track('publisher', 'basic', draft.publisher.trim() !== initial.publisher.trim(), draft.publisherLock, initial.publisherLock, draft.publisher.trim())
  track('language', 'basic', draft.language.trim() !== initial.language.trim(), draft.languageLock, initial.languageLock, draft.language.trim())

  const ageInit = initial.ageRating.trim() ? Number(initial.ageRating.trim()) : null
  const ageCurr = draft.ageRating.trim() ? (/^\d+$/.test(draft.ageRating.trim()) ? Number(draft.ageRating.trim()) : draft.ageRating.trim()) : null
  track('ageRating', 'basic', ageCurr !== ageInit, draft.ageRatingLock, initial.ageRatingLock, ageCurr)

  const totalInit = initial.totalBookCount.trim() ? Number(initial.totalBookCount.trim()) : null
  const totalCurr = draft.totalBookCount.trim()
    ? (/^\d+$/.test(draft.totalBookCount.trim()) ? Number(draft.totalBookCount.trim()) : draft.totalBookCount.trim())
    : null
  track('totalBookCount', 'basic', totalCurr !== totalInit, draft.totalBookCountLock, initial.totalBookCountLock, totalCurr)

  const altInit = normalizeAlternateTitles(initial.alternateTitles)
  const altCurr = normalizeAlternateTitles(draft.alternateTitles)
  track('alternateTitles', 'alternateTitles', !sameJson(altCurr, altInit), draft.alternateTitlesLock, initial.alternateTitlesLock, altCurr)

  const genresInit = normalizeSet(initial.genres)
  const genresCurr = normalizeSet(draft.genres)
  track('genres', 'tags', !sameJson(genresCurr, genresInit), draft.genresLock, initial.genresLock, genresCurr)

  const tagsInit = normalizeSet(initial.tags)
  const tagsCurr = normalizeSet(draft.tags)
  track('tags', 'tags', !sameJson(tagsCurr, tagsInit), draft.tagsLock, initial.tagsLock, tagsCurr)

  const linksInit = normalizeLinks(initial.links)
  const linksCurr = normalizeLinks(draft.links)
  track('links', 'links', !sameJson(linksCurr, linksInit), draft.linksLock, initial.linksLock, linksCurr)

  const sharingInit = normalizeSet(initial.sharingLabels)
  const sharingCurr = normalizeSet(draft.sharingLabels)
  track('sharingLabels', 'sharing', !sameJson(sharingCurr, sharingInit), draft.sharingLabelsLock, initial.sharingLabelsLock, sharingCurr)

  return {
    patch,
    changedFields,
    tabCounts,
    totalCount: changedFields.size,
  }
}

export function getBookChanges(initial: BookDraft, draft: BookDraft): ChangeSummary<BookTabId> {
  const patch: Record<string, unknown> = {}
  const changedFields = new Set<string>()
  const tabCounts: Record<BookTabId, number> = {
    basic: 0,
    authors: 0,
    tags: 0,
    links: 0,
    poster: 0,
  }

  function track(
    key: string,
    tab: BookTabId,
    changedValue: boolean,
    lockValue: boolean,
    initialLock: boolean,
    serialized: unknown,
  ) {
    const lockChanged = lockValue !== initialLock
    if (!changedValue && !lockChanged) return
    changedFields.add(key)
    tabCounts[tab] += 1
    patch[`${key}Lock`] = lockValue
    if (changedValue) patch[key] = serialized
  }

  track('title', 'basic', draft.title.trim() !== initial.title.trim(), draft.titleLock, initial.titleLock, draft.title.trim())
  track('number', 'basic', draft.number.trim() !== initial.number.trim(), draft.numberLock, initial.numberLock, draft.number.trim())

  const sortInit = Number(initial.numberSort.trim())
  const sortCurr = draft.numberSort.trim() ? Number(draft.numberSort.trim()) : NaN
  track(
    'numberSort',
    'basic',
    draft.numberSort.trim() !== initial.numberSort.trim() && (!Number.isFinite(sortCurr) || sortCurr !== sortInit || draft.numberSort.trim() !== initial.numberSort.trim()),
    draft.numberSortLock,
    initial.numberSortLock,
    Number.isFinite(sortCurr) ? sortCurr : draft.numberSort.trim(),
  )

  track('summary', 'basic', draft.summary.trim() !== initial.summary.trim(), draft.summaryLock, initial.summaryLock, draft.summary.trim())

  const dateInit = initial.releaseDate.trim() || null
  const dateCurr = draft.releaseDate.trim() || null
  track('releaseDate', 'basic', dateCurr !== dateInit, draft.releaseDateLock, initial.releaseDateLock, dateCurr)

  const isbnInit = initial.isbn.replace(/[-\s]/g, '')
  const isbnCurr = draft.isbn.replace(/[-\s]/g, '')
  track('isbn', 'basic', isbnCurr !== isbnInit, draft.isbnLock, initial.isbnLock, isbnCurr)

  const authorsInit = normalizeAuthors(initial.authors)
  const authorsCurr = normalizeAuthors(draft.authors)
  track('authors', 'authors', !sameJson(authorsCurr, authorsInit), draft.authorsLock, initial.authorsLock, authorsCurr)

  const tagsInit = normalizeSet(initial.tags)
  const tagsCurr = normalizeSet(draft.tags)
  track('tags', 'tags', !sameJson(tagsCurr, tagsInit), draft.tagsLock, initial.tagsLock, tagsCurr)

  const linksInit = normalizeLinks(initial.links)
  const linksCurr = normalizeLinks(draft.links)
  track('links', 'links', !sameJson(linksCurr, linksInit), draft.linksLock, initial.linksLock, linksCurr)

  return {
    patch,
    changedFields,
    tabCounts,
    totalCount: changedFields.size,
  }
}
