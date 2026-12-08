import type { Book } from '../api/books'
import type { Series } from '../api/series'

export type BulkSetMode = 'append' | 'replace'

export interface BulkAuthorRow {
  name: string
  role: string
}

export interface BulkSeriesDraft {
  status: string
  statusLock: boolean
  statusTouched: boolean
  readingDirection: string
  readingDirectionLock: boolean
  readingDirectionTouched: boolean
  publisher: string
  publisherLock: boolean
  publisherTouched: boolean
  language: string
  languageLock: boolean
  languageTouched: boolean
  ageRating: string
  ageRatingLock: boolean
  ageRatingTouched: boolean
  genres: string[]
  genresMode: BulkSetMode
  genresLock: boolean
  genresTouched: boolean
  tags: string[]
  tagsMode: BulkSetMode
  tagsLock: boolean
  tagsTouched: boolean
  sharingLabels: string[]
  sharingLabelsMode: BulkSetMode
  sharingLabelsLock: boolean
  sharingLabelsTouched: boolean
  mixed: {
    status: boolean
    readingDirection: boolean
    publisher: boolean
    language: boolean
    ageRating: boolean
  }
}

export interface PerBookBasicRow {
  id: string
  label: string
  title: string
  titleLock: boolean
  number: string
  numberLock: boolean
  numberSort: string
  numberSortLock: boolean
  releaseDate: string
  releaseDateLock: boolean
  isbn: string
  isbnLock: boolean
}

export interface BulkBookDraft {
  authors: BulkAuthorRow[]
  authorsMode: BulkSetMode
  authorsLock: boolean
  authorsTouched: boolean
  tags: string[]
  tagsMode: BulkSetMode
  tagsLock: boolean
  tagsTouched: boolean
  perBook: Record<string, PerBookBasicRow>
  initialPerBook: Record<string, PerBookBasicRow>
}

function uniqueScalar<T>(values: T[]): { mixed: boolean; value: T | undefined } {
  const first = values[0]
  for (let i = 1; i < values.length; i += 1) {
    if (values[i] !== first) return { mixed: true, value: undefined }
  }
  return { mixed: false, value: first }
}

function uniformLock(flags: boolean[]): boolean {
  return flags.length > 0 && flags.every(Boolean)
}

function isValidIsoDate(value: string): boolean {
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

function isValidIsbn13(value: string): boolean {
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

function isValidLanguageTag(value: string): boolean {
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

function mergeTags(existing: string[], incoming: string[], mode: BulkSetMode): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  const source = mode === 'append' ? [...existing, ...incoming] : [...incoming]
  for (const raw of source) {
    const clean = raw.trim()
    const key = clean.toLowerCase()
    if (!clean || seen.has(key)) continue
    seen.add(key)
    out.push(clean)
  }
  return out
}

function mergeAuthors(
  existing: BulkAuthorRow[],
  incoming: BulkAuthorRow[],
  mode: BulkSetMode,
): BulkAuthorRow[] {
  const seen = new Set<string>()
  const out: BulkAuthorRow[] = []
  const source = mode === 'append' ? [...existing, ...incoming] : [...incoming]
  for (const row of source) {
    const name = row.name.trim()
    const role = row.role.trim().toLowerCase()
    if (!name || !role) continue
    const key = `${role}\0${name.toLowerCase()}`
    if (seen.has(key)) continue
    seen.add(key)
    out.push({ name, role })
  }
  return out
}

export function createBulkSeriesDraft(seriesList: readonly Series[]): BulkSeriesDraft {
  const status = uniqueScalar(seriesList.map(s => s.metadata.status))
  const direction = uniqueScalar(seriesList.map(s => s.metadata.readingDirection ?? ''))
  const publisher = uniqueScalar(seriesList.map(s => s.metadata.publisher ?? ''))
  const language = uniqueScalar(seriesList.map(s => s.metadata.language ?? ''))
  const age = uniqueScalar(seriesList.map(s => s.metadata.ageRating ?? null))

  return {
    status: status.mixed ? '' : (status.value ?? ''),
    statusLock: uniformLock(seriesList.map(s => s.metadata.statusLock)),
    statusTouched: false,
    readingDirection: direction.mixed ? '' : (direction.value ?? ''),
    readingDirectionLock: uniformLock(seriesList.map(s => s.metadata.readingDirectionLock)),
    readingDirectionTouched: false,
    publisher: publisher.mixed ? '' : (publisher.value ?? ''),
    publisherLock: uniformLock(seriesList.map(s => s.metadata.publisherLock)),
    publisherTouched: false,
    language: language.mixed ? '' : (language.value ?? ''),
    languageLock: uniformLock(seriesList.map(s => s.metadata.languageLock)),
    languageTouched: false,
    ageRating: age.mixed || age.value === null || age.value === undefined ? '' : String(age.value),
    ageRatingLock: uniformLock(seriesList.map(s => s.metadata.ageRatingLock)),
    ageRatingTouched: false,
    genres: [],
    genresMode: 'append',
    genresLock: uniformLock(seriesList.map(s => s.metadata.genresLock)),
    genresTouched: false,
    tags: [],
    tagsMode: 'append',
    tagsLock: uniformLock(seriesList.map(s => s.metadata.tagsLock)),
    tagsTouched: false,
    sharingLabels: [],
    sharingLabelsMode: 'append',
    sharingLabelsLock: uniformLock(seriesList.map(s => s.metadata.sharingLabelsLock)),
    sharingLabelsTouched: false,
    mixed: {
      status: status.mixed,
      readingDirection: direction.mixed,
      publisher: publisher.mixed,
      language: language.mixed,
      ageRating: age.mixed,
    },
  }
}

export function validateBulkSeriesDraft(draft: BulkSeriesDraft): Record<string, string> {
  const errors: Record<string, string> = {}
  if (draft.languageTouched && draft.language.trim() && !isValidLanguageTag(draft.language)) {
    errors.language = '请输入有效的 BCP-47 语言代码（如 zh-Hans、ja、en）'
  }
  if (draft.ageRatingTouched && draft.ageRating.trim() && !/^\d+$/.test(draft.ageRating.trim())) {
    errors.ageRating = '年龄分级必须是大于或等于 0 的整数数字'
  }
  return errors
}

export function countBulkSeriesChanges(draft: BulkSeriesDraft) {
  const basic = [
    draft.statusTouched,
    draft.readingDirectionTouched,
    draft.publisherTouched,
    draft.languageTouched,
    draft.ageRatingTouched,
  ].filter(Boolean).length
  const tags = [draft.genresTouched, draft.tagsTouched].filter(Boolean).length
  const sharing = draft.sharingLabelsTouched ? 1 : 0
  return {
    tabCounts: { basic, tags, sharing },
    totalCount: basic + tags + sharing,
  }
}

export function buildSeriesBulkPatches(
  seriesList: readonly Series[],
  draft: BulkSeriesDraft,
): { id: string; patch: Record<string, unknown> }[] {
  return seriesList.map(series => {
    const patch: Record<string, unknown> = {}
    if (draft.statusTouched && draft.status) {
      patch.status = draft.status
      patch.statusLock = draft.statusLock
    }
    if (draft.readingDirectionTouched) {
      patch.readingDirection = draft.readingDirection || null
      patch.readingDirectionLock = draft.readingDirectionLock
    }
    if (draft.publisherTouched) {
      patch.publisher = draft.publisher.trim()
      patch.publisherLock = draft.publisherLock
    }
    if (draft.languageTouched) {
      patch.language = draft.language.trim()
      patch.languageLock = draft.languageLock
    }
    if (draft.ageRatingTouched) {
      patch.ageRating = draft.ageRating.trim() ? Number(draft.ageRating.trim()) : null
      patch.ageRatingLock = draft.ageRatingLock
    }
    if (draft.genresTouched) {
      patch.genres = mergeTags(series.metadata.genres ?? [], draft.genres, draft.genresMode)
      patch.genresLock = draft.genresLock
    }
    if (draft.tagsTouched) {
      patch.tags = mergeTags(series.metadata.tags ?? [], draft.tags, draft.tagsMode)
      patch.tagsLock = draft.tagsLock
    }
    if (draft.sharingLabelsTouched) {
      patch.sharingLabels = mergeTags(
        series.metadata.sharingLabels ?? [],
        draft.sharingLabels,
        draft.sharingLabelsMode,
      )
      patch.sharingLabelsLock = draft.sharingLabelsLock
    }
    return { id: series.id, patch }
  })
}

function toPerBookRow(book: Book): PerBookBasicRow {
  return {
    id: book.id,
    label: book.name || book.metadata.title,
    title: book.metadata.title ?? '',
    titleLock: Boolean(book.metadata.titleLock),
    number: book.metadata.number ?? '',
    numberLock: Boolean(book.metadata.numberLock),
    numberSort: String(book.metadata.numberSort ?? 0),
    numberSortLock: Boolean(book.metadata.numberSortLock),
    releaseDate: book.metadata.releaseDate ?? '',
    releaseDateLock: Boolean(book.metadata.releaseDateLock),
    isbn: book.metadata.isbn ?? '',
    isbnLock: Boolean(book.metadata.isbnLock),
  }
}

export function createBulkBookDraft(books: readonly Book[]): BulkBookDraft {
  const perBook: Record<string, PerBookBasicRow> = {}
  const initialPerBook: Record<string, PerBookBasicRow> = {}
  for (const book of books) {
    perBook[book.id] = toPerBookRow(book)
    initialPerBook[book.id] = toPerBookRow(book)
  }
  return {
    authors: [],
    authorsMode: 'append',
    authorsLock: uniformLock(books.map(b => b.metadata.authorsLock)),
    authorsTouched: false,
    tags: [],
    tagsMode: 'append',
    tagsLock: uniformLock(books.map(b => b.metadata.tagsLock)),
    tagsTouched: false,
    perBook,
    initialPerBook,
  }
}

export function validateBulkBookDraft(draft: BulkBookDraft): Record<string, string> {
  const errors: Record<string, string> = {}
  if (draft.authorsTouched) {
    draft.authors.forEach((row, index) => {
      if (!row.name.trim() || !row.role.trim()) {
        errors[`authors.${index}`] = '请填写作者角色和姓名'
      }
    })
  }
  for (const row of Object.values(draft.perBook)) {
    if (!row.title.trim()) errors[`${row.id}.title`] = '标题不能为空'
    if (!row.number.trim()) errors[`${row.id}.number`] = '编号不能为空'
    const num = Number(row.numberSort.trim())
    if (!row.numberSort.trim() || !Number.isFinite(num)) {
      errors[`${row.id}.numberSort`] = '排序编号必须是有效数字'
    }
    if (!isValidIsoDate(row.releaseDate)) {
      errors[`${row.id}.releaseDate`] = '发行日格式须为 YYYY-MM-DD'
    }
    if (!isValidIsbn13(row.isbn)) {
      errors[`${row.id}.isbn`] = '请输入有效的 13 位 ISBN'
    }
  }
  return errors
}

export function countBulkBookChanges(draft: BulkBookDraft) {
  let basic = 0
  for (const [id, row] of Object.entries(draft.perBook)) {
    const init = draft.initialPerBook[id]
    if (!init) continue
    if (
      row.title.trim() !== init.title.trim()
      || row.titleLock !== init.titleLock
      || row.number.trim() !== init.number.trim()
      || row.numberLock !== init.numberLock
      || row.numberSort.trim() !== init.numberSort.trim()
      || row.numberSortLock !== init.numberSortLock
      || (row.releaseDate.trim() || null) !== (init.releaseDate.trim() || null)
      || row.releaseDateLock !== init.releaseDateLock
      || row.isbn.replace(/[-\s]/g, '') !== init.isbn.replace(/[-\s]/g, '')
      || row.isbnLock !== init.isbnLock
    ) {
      basic += 1
    }
  }
  const authors = draft.authorsTouched ? 1 : 0
  const tags = draft.tagsTouched ? 1 : 0
  return {
    tabCounts: { authors, tags, basic },
    totalCount: authors + tags + basic,
  }
}

export function buildBookBulkPatches(
  books: readonly Book[],
  draft: BulkBookDraft,
): Record<string, Record<string, unknown>> {
  const result: Record<string, Record<string, unknown>> = {}
  for (const book of books) {
    const patch: Record<string, unknown> = {}
    if (draft.authorsTouched) {
      patch.authors = mergeAuthors(book.metadata.authors ?? [], draft.authors, draft.authorsMode)
      patch.authorsLock = draft.authorsLock
    }
    if (draft.tagsTouched) {
      patch.tags = mergeTags(book.metadata.tags ?? [], draft.tags, draft.tagsMode)
      patch.tagsLock = draft.tagsLock
    }
    const row = draft.perBook[book.id]
    const init = draft.initialPerBook[book.id]
    if (row && init) {
      if (row.title.trim() !== init.title.trim() || row.titleLock !== init.titleLock) {
        if (row.title.trim() !== init.title.trim()) patch.title = row.title.trim()
        patch.titleLock = row.titleLock
      }
      if (row.number.trim() !== init.number.trim() || row.numberLock !== init.numberLock) {
        if (row.number.trim() !== init.number.trim()) patch.number = row.number.trim()
        patch.numberLock = row.numberLock
      }
      if (row.numberSort.trim() !== init.numberSort.trim() || row.numberSortLock !== init.numberSortLock) {
        if (row.numberSort.trim() !== init.numberSort.trim()) patch.numberSort = Number(row.numberSort.trim())
        patch.numberSortLock = row.numberSortLock
      }
      const nextDate = row.releaseDate.trim() || null
      const initDate = init.releaseDate.trim() || null
      if (nextDate !== initDate || row.releaseDateLock !== init.releaseDateLock) {
        if (nextDate !== initDate) patch.releaseDate = nextDate
        patch.releaseDateLock = row.releaseDateLock
      }
      const nextIsbn = row.isbn.replace(/[-\s]/g, '')
      const initIsbn = init.isbn.replace(/[-\s]/g, '')
      if (nextIsbn !== initIsbn || row.isbnLock !== init.isbnLock) {
        if (nextIsbn !== initIsbn) patch.isbn = nextIsbn
        patch.isbnLock = row.isbnLock
      }
    }
    if (Object.keys(patch).length > 0) result[book.id] = patch
  }
  return result
}
