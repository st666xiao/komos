import { getBook, type Book } from './books'
import { api, ApiError, describeApiError } from './client'
import type { CatalogPage } from './pagination'
import type { Collection } from './collections'
import type { ReadList } from './readlists'
import { getSeries, type Series } from './series'

export interface SearchHit {
  id: string
  seriesId: string
  title: string
  seriesTitle: string
  displayTitle: string | null
  seriesDisplayTitle: string | null
  hiddenUpdatedAt?: string | null
}
interface RrPage {
  content: SearchHit[]
  totalElements: number
  libraryCounts?: Record<string, number>
  facets?: SearchFacets
}
interface SearchFacets {
  series: number
  readStatus: Record<string, number>
  formats: Record<string, number>
}
export interface SearchFilters {
  libraries: string[]
  status: string
  format: string
  includeHidden: boolean
  finished: boolean
}

const fields: Record<string, string> = {
  作者: 'author', 标签: 'tag', 书名: 'title', 出版: 'publisher',
  artist: 'tag', group: 'tag', circle: 'tag', parody: 'tag', event: 'tag',
  character: 'tag', dlsite: 'tag', creator: 'tag',
}
const statuses = { 未读: 'UNREAD', 已读: 'READ', 在读: 'IN_PROGRESS' } as const
export const searchFormats = ['CBZ', 'CBR', 'EPUB', 'PDF'] as const

export function parseSearch(text: string) {
  const rr = new URLSearchParams()
  let qualified = false
  let format = ''
  let status = ''
  let excludedStatus = ''
  let invalid = false
  const terms: string[] = []
  for (const part of text.match(/(?:[^\s"]|"(?:[^"\\]|\\.)*")+/g) ?? []) {
    const [negative, key, value] = part.match(/^(-?)([^:]+):(.+)$/)?.slice(1) ?? []
    const readName = part.replace(/^-/, '') as keyof typeof statuses
    if (Object.hasOwn(statuses, readName)) {
      if (part.startsWith('-')) excludedStatus = statuses[readName]
      else status = statuses[readName]
    } else if (!negative && (key === '格式' || key === 'format')) {
      format = value.replace(/^"|"$/g, '').toUpperCase()
      invalid ||= !(searchFormats as readonly string[]).includes(format)
    } else if (!negative && (key === 'tag' || key === '标签') && !rr.has('tag') && !value.endsWith('*') && !value.endsWith('?')) {
      rr.set('tag', value.replace(/^"|"$/g, ''))
      // Preserve the same predicate if another term selects the compatibility parser.
      terms.push('tag:' + value)
    } else if (key && Object.hasOwn(fields, key)) {
      const field = fields[key]
      const encoded = /^[a-z]+$/.test(key) ? JSON.stringify(key + ':' + value.replace(/^"|"$/g, '')) : value
      terms.push(negative + field + ':' + encoded)
      qualified = true
    } else {
      qualified ||= /[:*"()]/.test(part) || /^(?:-|AND$|OR$|NOT$)/.test(part) || part.includes('?')
      terms.push(part)
    }
  }
  const plain = rr.has('tag') ? terms.filter(term => !term.startsWith('tag:')) : terms
  if (plain.length) rr.set('q', plain.join(' '))
  return { rr, qualified, syntax: terms.join(' '), format, status, excludedStatus, invalid }
}

function rrSearch(query: URLSearchParams, signal: AbortSignal) {
  return api<RrPage>(`/api/rr/v1/search?${query}`, { signal })
}

function searchCatalog<T>(entity: 'books' | 'series', query: URLSearchParams, syntax: string, conditions: unknown[], signal: AbortSignal) {
  return api<CatalogPage<T>>(`/api/v1/${entity}/list?${query}`, {
    method: 'POST', signal,
    json: {
      ...(syntax ? { fullTextSearch: syntax } : {}),
      ...(conditions.length ? { condition: { allOf: conditions } } : {}),
    },
  })
}

export function searchAuthorSeries(author: string, signal: AbortSignal) {
  return searchCatalog<Series>('series', new URLSearchParams({ size: '7', deleted: 'false' }),
    'author:' + JSON.stringify(author), [], signal)
}

export type SearchDirectHit =
  | { kind: 'series'; item: Series; displayTitle?: string | null }
  | { kind: 'book'; item: Book; displayTitle?: string | null }

export interface SearchWord {
  label: string
  query: string
  kind: 'title' | 'series'
}

export async function searchSuggestions(text: string, signal: AbortSignal) {
  const { rr: plain, qualified, syntax, status, excludedStatus, format, invalid } = parseSearch(text)
  const direct: SearchDirectHit[] = []
  const words: SearchWord[] = []
  if (invalid) return { direct, words }
  const limit = 3
  const suggestWords = !format && !excludedStatus
  const rr = qualified ? new URLSearchParams({ syntax }) : plain
  rr.set('size', '6')
  if (status) rr.set('readStatus', status)
  if (excludedStatus) rr.set('excludedReadStatus', excludedStatus)
  if (format) rr.set('format', format)
  const [results, qualifiedWords] = await Promise.all([
    rrSearch(rr, signal).catch(() => undefined),
    qualified && suggestWords
      ? searchCatalog<Book>('books', new URLSearchParams({ size: '6', deleted: 'false' }), syntax,
        status ? [{ readStatus: { operator: 'is', value: status } }] : [], signal).catch(() => undefined)
      : undefined,
  ])
  if (qualifiedWords) {
    const titles = new Set(qualifiedWords.content.map(book => book.metadata.title || book.name))
    for (const label of titles) words.push({ label, query: 'title:' + JSON.stringify(label), kind: 'title' })
  } else if (!qualified && suggestWords && results) {
    const names = new Map<string, SearchWord>()
    for (const hit of results.content) {
      const title = hit.displayTitle || hit.title
      const series = hit.seriesDisplayTitle || hit.seriesTitle
      if (series && !names.has(series)) names.set(series, { label: series, query: series, kind: 'series' })
      if (title && !names.has(title)) names.set(title, { label: title, query: title, kind: 'title' })
    }
    words.push(...[...names.values()].slice(0, 6))
  }
  if (!results || signal.aborted) return { direct, words }

  // 确认系列名也命中，避免只匹配单本标题时跳到它的系列。
  const terms = (rr.get('q') ?? '').toLowerCase().split(/\s+/).filter(Boolean)
  const seriesHits = new Map<string, SearchHit>()
  for (const hit of results.content) {
    if (seriesHits.size === limit) break
    if (terms.length && [hit.seriesTitle, hit.seriesDisplayTitle].some(title =>
      title && terms.every(term => title.toLowerCase().includes(term)))) seriesHits.set(hit.seriesId, hit)
  }
  const [series, books] = await Promise.all([
    Promise.all([...seriesHits.values()].map(async hit => {
      const item = await getSeries(hit.seriesId, signal).catch(() => undefined)
      if (item && !item.deleted) return { kind: 'series' as const, item, displayTitle: hit.seriesDisplayTitle }
    })),
    hydrate(results.content.slice(0, limit), signal).catch(() => []),
  ])
  for (const hit of series) if (hit) direct.push(hit)
  const bookHits = new Map(results.content.map(hit => [hit.id, hit]))
  for (const item of books) {
    if (direct.length === limit) break
    direct.push({ kind: 'book', item, displayTitle: bookHits.get(item.id)?.displayTitle })
  }
  return { direct, words }
}

const PAGE_SIZE = 24

async function hydrate(rows: SearchHit[], signal: AbortSignal) {
  const books: Book[] = []
  for (let offset = 0; offset < rows.length; offset += 6) {
    const batch = await Promise.all(rows.slice(offset, offset + 6).map(async hit => {
      try {
        return await getBook(hit.id, signal)
      } catch (error) {
        if (error instanceof ApiError && [403, 404].includes(error.status)) return undefined
        throw error
      }
    }))
    books.push(...batch.filter((book): book is Book => Boolean(book)))
  }
  return books
}

interface SearchGroups {
  collections: CatalogPage<Collection & { summary: string }>
  readlists: CatalogPage<ReadList>
}

function searchBlock<T>(request: () => Promise<T>) {
  const block = {
    data: undefined as T | undefined,
    error: '',
    async load() {
      try {
        block.data = await request()
        block.error = ''
      } catch (cause) {
        block.error = describeApiError(cause)
      }
    },
  }
  return block
}

export type SearchBlock = 'books' | 'series' | 'groups'

export function createRoomSearch(text: string, filters: SearchFilters, page: number, signal: AbortSignal) {
  const { rr, qualified, syntax, status, excludedStatus, format, invalid } = parseSearch(text)
  const readStatus = status || filters.status
  const mediaFormat = format || filters.format
  const empty = {
    books: [], bookHits: [], libraryCounts: {}, facets: { series: 0, readStatus: {}, formats: {} } as SearchFacets,
    bookTotal: 0,
    pages: 0,
  }
  const query = new URLSearchParams({ size: String(PAGE_SIZE), page: String(page), deleted: 'false' })
  const scope = filters.libraries.join(',')
  if (scope) query.set('library_id', scope)
  const condition = [
    ...(readStatus ? [{ readStatus: { operator: 'is', value: readStatus } }] : []),
    ...(excludedStatus ? [{ readStatus: { operator: 'isNot', value: excludedStatus } }] : []),
  ]
  const simpleSeries = Boolean(text && !readStatus && !excludedStatus && !mediaFormat && !rr.has('tag') && !filters.includeHidden)
  const seriesCondition = filters.finished ? [{ seriesStatus: { operator: 'is', value: 'ENDED' } }] : []
  const books = searchBlock(async () => {
    const search = qualified ? new URLSearchParams({ syntax }) : new URLSearchParams(rr)
    search.set('size', String(PAGE_SIZE))
    search.set('page', String(page))
    if (scope) search.set('libraryIds', scope)
    if (filters.includeHidden) search.set('includeHidden', 'true')
    if (readStatus) search.set('readStatus', readStatus)
    if (excludedStatus) search.set('excludedReadStatus', excludedStatus)
    if (mediaFormat) search.set('format', mediaFormat)
    if (filters.finished) search.set('finished', 'true')
    search.set('countByLibrary', 'true')
    search.set('facets', 'true')
    const result = await rrSearch(search, signal)
    return {
      books: await hydrate(result.content, signal), bookHits: result.content,
      pages: Math.ceil(result.totalElements / PAGE_SIZE), bookTotal: result.totalElements,
      libraryCounts: result.libraryCounts ?? {}, facets: result.facets ?? empty.facets,
    }
  })

  const series = searchBlock(async () => simpleSeries || qualified && !filters.includeHidden && !mediaFormat
    ? searchCatalog<Series>('series', query, syntax, [...condition, ...seriesCondition], signal)
    : undefined)
  const groupQuery = new URLSearchParams(query)
  groupQuery.set('search', text)
  const groups = searchBlock(async () => text && !qualified && !readStatus && !excludedStatus && !mediaFormat && !rr.has('tag') && !filters.finished
    ? api<SearchGroups>(`/api/rr/v1/search/groups?${groupQuery}`, { signal })
    : undefined)
  const blocks = { books, series, groups }

  return async (retry?: SearchBlock) => {
    if (!invalid && (!readStatus || readStatus !== excludedStatus)) {
      if (retry) await blocks[retry].load()
      else await Promise.all(Object.values(blocks).map(block => block.load()))
    }
    const items = books.data ?? empty
    const matchingSeries = series.data
    const matchingGroups = groups.data
    return {
      ...items,
      series: matchingSeries?.content ?? [], seriesTotal: matchingSeries?.totalElements ?? items.facets.series,
      lists: matchingGroups?.readlists.content ?? [], listTotal: matchingGroups?.readlists.totalElements ?? 0,
      collections: matchingGroups?.collections.content ?? [], collectionTotal: matchingGroups?.collections.totalElements ?? 0,
      pages: Math.max(items.pages, matchingSeries?.totalPages ?? 0, matchingGroups?.readlists.totalPages ?? 0, matchingGroups?.collections.totalPages ?? 0),
      errors: { books: books.error, series: series.error, groups: groups.error },
    }
  }
}
