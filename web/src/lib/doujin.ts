import type { BlockedTag, DoujinBookCard, DoujinBookDetailData, ParsedDoujinFilters } from '../api/doujin'

type FilenameFields = Pick<DoujinBookDetailData['parsed'], 'authors' | 'circles' | 'parodies' | 'event' | 'language' | 'translators' | 'flags'>

export function filenameTags(parsed: FilenameFields, existing: readonly string[]): string[] {
  const fields = {
    artist: parsed.authors,
    group: parsed.circles,
    parody: parsed.parodies.map(parody => parody.value),
    event: [parsed.event],
    language: [parsed.language],
    translator: parsed.translators,
    flag: parsed.flags,
  }
  const tags = Object.entries(fields).flatMap(([namespace, values]) => values.flatMap(value => {
    const trimmed = value?.trim()
    return trimmed ? [`${namespace}:${trimmed}`] : []
  }))
  return newTags(tags, existing)
}

export function newTags(candidates: readonly string[], existing: readonly string[]): string[] {
  const seen = new Set(existing.map(tag => tag.trim().toLowerCase()))
  return candidates.filter(tag => {
    const key = tag.toLowerCase()
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

export const DOUJIN_PREF_KEYS = {
  blockedTags: 'doujinBlockedTags',
  blockedTagsEnabled: 'doujinBlockedTagsEnabled',
  preferredTranslators: 'doujinPreferredTranslators',
} as const

export interface DoujinFilterState {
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
  eventKind: string[]
  eventFrom: string
  eventTo: string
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
  readStatus: '' | 'UNREAD' | 'IN_PROGRESS' | 'READ'
  text: string[]
  excludeText: string[]
}

export type DoujinTriDimension =
  | 'parody'
  | 'character'
  | 'group'
  | 'artist'
  | 'event'
  | 'language'
  | 'translator'
  | 'tag'
  | 'flag'

const TRI_EXCLUDE_KEY: Record<DoujinTriDimension, keyof DoujinFilterState> = {
  parody: 'excludeParody',
  character: 'excludeCharacter',
  group: 'excludeGroup',
  artist: 'excludeArtist',
  event: 'excludeEvent',
  language: 'excludeLanguage',
  translator: 'excludeTranslator',
  tag: 'excludeTag',
  flag: 'excludeFlag',
}

export const NAMESPACE_LABELS: Record<string, string> = {
  parody: '原作',
  character: '角色',
  group: '社团',
  artist: '作者',
  female: '女性',
  male: '男性',
  mixed: '混合',
  other: '其他',
  language: '语言',
  cosplayer: 'Coser',
  location: '场景',
  reclass: '重新分类',
  flag: '标记',
  event: '展会',
  translator: '汉化',
}

const NAMESPACE_ALIASES: Record<string, string> = {
  parody: 'parody',
  '原作': 'parody',
  character: 'character',
  '角色': 'character',
  group: 'group',
  circle: 'group',
  '社团': 'group',
  artist: 'artist',
  author: 'artist',
  '作者': 'artist',
  female: 'female',
  '女性': 'female',
  male: 'male',
  '男性': 'male',
  mixed: 'mixed',
  '混合': 'mixed',
  other: 'other',
  '其他': 'other',
  language: 'language',
  '语言': 'language',
  flag: 'flag',
  '标记': 'flag',
  cosplayer: 'cosplayer',
  location: 'location',
  reclass: 'reclass',
}

export const FLAG_LABELS: Record<string, string> = {
  uncensored: '无修正',
  colorized: '全彩',
  digital: 'DL 版',
  ai: 'AI 生成',
  tankoubon: '单行本',
  anthology: '合志',
  cg: 'CG 集',
  ongoing: '连载中',
}

export const EVENT_KIND_LABELS: Record<string, string> = {
  comiket: 'Comiket',
  comitia: 'COMITIA',
  reitaisai: '例大祭',
  ff: 'FF',
  suncre: 'サンクリ',
  kouroumu: '红楼梦',
  comic1: 'COMIC1',
  date: '日期',
  none: '无展会（DL / 网络）',
  other: '其他展会',
}

export function createEmptyDoujinFilters(): DoujinFilterState {
  return {
    parody: [],
    excludeParody: [],
    character: [],
    excludeCharacter: [],
    group: [],
    excludeGroup: [],
    artist: [],
    excludeArtist: [],
    event: [],
    excludeEvent: [],
    eventKind: [],
    eventFrom: '',
    eventTo: '',
    language: [],
    excludeLanguage: [],
    translator: [],
    excludeTranslator: [],
    tag: [],
    excludeTag: [],
    flag: [],
    excludeFlag: [],
    minPages: null,
    maxPages: null,
    readStatus: '',
    text: [],
    excludeText: [],
  }
}

export function doujinFiltersFromParsed(parsed: ParsedDoujinFilters): DoujinFilterState {
  return {
    ...createEmptyDoujinFilters(),
    parody: [...(parsed.parody ?? [])],
    excludeParody: [...(parsed.excludeParody ?? [])],
    character: [...(parsed.character ?? [])],
    excludeCharacter: [...(parsed.excludeCharacter ?? [])],
    group: [...(parsed.group ?? [])],
    excludeGroup: [...(parsed.excludeGroup ?? [])],
    artist: [...(parsed.artist ?? [])],
    excludeArtist: [...(parsed.excludeArtist ?? [])],
    event: [...(parsed.event ?? [])],
    excludeEvent: [...(parsed.excludeEvent ?? [])],
    eventFrom: parsed.eventFrom ?? '',
    eventTo: parsed.eventTo ?? '',
    language: [...(parsed.language ?? [])],
    excludeLanguage: [...(parsed.excludeLanguage ?? [])],
    translator: [...(parsed.translator ?? [])],
    excludeTranslator: [...(parsed.excludeTranslator ?? [])],
    tag: [...(parsed.tag ?? [])],
    excludeTag: [...(parsed.excludeTag ?? [])],
    flag: [...(parsed.flag ?? [])],
    excludeFlag: [...(parsed.excludeFlag ?? [])],
    minPages: parsed.minPages ?? null,
    maxPages: parsed.maxPages ?? null,
    readStatus: (parsed.readStatus || '') as DoujinFilterState['readStatus'],
    text: [...(parsed.text ?? [])],
    excludeText: [...(parsed.excludeText ?? [])],
  }
}

function normVal(v: string) {
  return v.trim().toLowerCase()
}

export function getTriState(state: DoujinFilterState, dim: DoujinTriDimension, value: string): 'none' | 'include' | 'exclude' {
  const key = normVal(value)
  const inc = state[dim] as string[]
  if (inc.some(item => normVal(item) === key)) return 'include'
  const exc = state[TRI_EXCLUDE_KEY[dim]] as string[]
  if (exc.some(item => normVal(item) === key)) return 'exclude'
  return 'none'
}

export function toggleDoujinTriState(state: DoujinFilterState, dim: DoujinTriDimension, value: string): DoujinFilterState {
  const key = normVal(value)
  const excKey = TRI_EXCLUDE_KEY[dim]
  const inc = (state[dim] as string[]).filter(item => normVal(item) !== key)
  const exc = (state[excKey] as string[]).filter(item => normVal(item) !== key)
  const current = getTriState(state, dim, value)
  if (current === 'none') inc.push(value)
  else if (current === 'include') exc.push(value)
  return { ...state, [dim]: inc, [excKey]: exc }
}

export function removeTriValue(state: DoujinFilterState, dim: DoujinTriDimension, value: string, excluded: boolean): DoujinFilterState {
  const key = normVal(value)
  const field = excluded ? TRI_EXCLUDE_KEY[dim] : dim
  return {
    ...state,
    [field]: (state[field] as string[]).filter(item => normVal(item) !== key),
  }
}

function quoteTerm(value: string) {
  return /[\s"]/.test(value) ? `"${value.replace(/"/g, '\\"')}"` : value
}

export function buildDoujinQueryString(state: DoujinFilterState): string {
  const parts: string[] = []
  const pushList = (prefix: string, items: string[], negated = false) => {
    for (const item of items) {
      parts.push(`${negated ? '-' : ''}${prefix}:${quoteTerm(item)}`)
    }
  }
  pushList('parody', state.parody)
  pushList('parody', state.excludeParody, true)
  pushList('character', state.character)
  pushList('character', state.excludeCharacter, true)
  pushList('group', state.group)
  pushList('group', state.excludeGroup, true)
  pushList('artist', state.artist)
  pushList('artist', state.excludeArtist, true)
  pushList('event', state.event)
  pushList('event', state.excludeEvent, true)
  pushList('language', state.language)
  pushList('language', state.excludeLanguage, true)
  pushList('translator', state.translator)
  pushList('translator', state.excludeTranslator, true)
  pushList('flag', state.flag)
  pushList('flag', state.excludeFlag, true)
  for (const tag of state.tag) {
    const idx = tag.indexOf(':')
    if (idx > 0) parts.push(`${tag.slice(0, idx)}:${quoteTerm(tag.slice(idx + 1))}`)
  }
  for (const tag of state.excludeTag) {
    const idx = tag.indexOf(':')
    if (idx > 0) parts.push(`-${tag.slice(0, idx)}:${quoteTerm(tag.slice(idx + 1))}`)
  }
  if (state.minPages !== null || state.maxPages !== null) {
    parts.push(`pages:${state.minPages ?? ''}..${state.maxPages ?? ''}`)
  }
  if (state.readStatus) {
    const map = { UNREAD: 'unread', IN_PROGRESS: 'in_progress', READ: 'read' } as const
    parts.push(`read:${map[state.readStatus]}`)
  }
  for (const word of state.text) parts.push(quoteTerm(word))
  for (const word of state.excludeText) parts.push(`-${quoteTerm(word)}`)
  return parts.join(' ')
}

export function doujinFilterCount(state: DoujinFilterState): number {
  return (
    state.parody.length +
    state.excludeParody.length +
    state.character.length +
    state.excludeCharacter.length +
    state.group.length +
    state.excludeGroup.length +
    state.artist.length +
    state.excludeArtist.length +
    state.event.length +
    state.excludeEvent.length +
    state.eventKind.length +
    Number(Boolean(state.eventFrom || state.eventTo)) +
    state.language.length +
    state.excludeLanguage.length +
    state.translator.length +
    state.excludeTranslator.length +
    state.tag.length +
    state.excludeTag.length +
    state.flag.length +
    state.excludeFlag.length +
    Number(state.minPages !== null || state.maxPages !== null) +
    Number(Boolean(state.readStatus)) +
    state.text.length +
    state.excludeText.length
  )
}

export function buildDoujinApiParams(
  state: DoujinFilterState,
  opts: {
    libraryId?: string
    sort?: string
    page?: number
    size?: number
    ignoreBlocked?: boolean
  } = {},
): URLSearchParams {
  const params = new URLSearchParams()
  if (opts.libraryId && opts.libraryId !== 'all') params.append('libraryId', opts.libraryId)
  const appendAll = (key: string, list: string[]) => {
    for (const item of list) params.append(key, item)
  }
  appendAll('parody', state.parody)
  appendAll('excludeParody', state.excludeParody)
  appendAll('character', state.character)
  appendAll('excludeCharacter', state.excludeCharacter)
  appendAll('group', state.group)
  appendAll('excludeGroup', state.excludeGroup)
  appendAll('artist', state.artist)
  appendAll('excludeArtist', state.excludeArtist)
  appendAll('event', state.event)
  appendAll('excludeEvent', state.excludeEvent)
  appendAll('eventKind', state.eventKind)
  if (state.eventFrom) params.set('eventFrom', state.eventFrom)
  if (state.eventTo) params.set('eventTo', state.eventTo)
  appendAll('language', state.language)
  appendAll('excludeLanguage', state.excludeLanguage)
  appendAll('translator', state.translator)
  appendAll('excludeTranslator', state.excludeTranslator)
  appendAll('tag', state.tag)
  appendAll('excludeTag', state.excludeTag)
  appendAll('flag', state.flag)
  appendAll('excludeFlag', state.excludeFlag)
  if (state.minPages !== null) params.set('minPages', String(state.minPages))
  if (state.maxPages !== null) params.set('maxPages', String(state.maxPages))
  if (state.readStatus) params.set('readStatus', state.readStatus)
  appendAll('text', state.text)
  appendAll('excludeText', state.excludeText)
  if (opts.ignoreBlocked) params.set('ignoreBlocked', 'true')
  if (opts.sort) params.set('sort', opts.sort)
  if (opts.page !== undefined) params.set('page', String(opts.page))
  if (opts.size !== undefined) params.set('size', String(opts.size))
  return params
}

export function serializeDoujinUrlQuery(
  state: DoujinFilterState,
  sort: string,
  groupBy: 'book' | 'circle',
  ignoreBlocked: boolean,
): Record<string, string | undefined> {
  const out: Record<string, string | undefined> = {}
  const hasFilters = doujinFilterCount(state) > 0
  if (hasFilters) out.df = JSON.stringify(state)
  if (sort && sort !== 'createdAt,desc') out.dsort = sort
  if (groupBy === 'circle') out.dgroup = 'circle'
  if (ignoreBlocked) out.dignore = '1'
  return out
}

export function parseDoujinUrlQuery(query: Record<string, unknown>): {
  filters: DoujinFilterState
  sort: string
  groupBy: 'book' | 'circle'
  ignoreBlocked: boolean
  initialRawQuery: string
} {
  let filters = createEmptyDoujinFilters()
  const rawDf = typeof query.df === 'string' ? query.df : ''
  if (rawDf) {
    try {
      const parsed = JSON.parse(rawDf) as Partial<DoujinFilterState>
      filters = {
        ...createEmptyDoujinFilters(),
        ...parsed,
        minPages: typeof parsed.minPages === 'number' && Number.isFinite(parsed.minPages) ? parsed.minPages : null,
        maxPages: typeof parsed.maxPages === 'number' && Number.isFinite(parsed.maxPages) ? parsed.maxPages : null,
      }
    } catch {
      // Ignore malformed JSON
    }
  }
  const sort = typeof query.dsort === 'string' && query.dsort ? query.dsort : 'createdAt,desc'
  const groupBy = query.dgroup === 'circle' ? 'circle' : 'book'
  const ignoreBlocked = query.dignore === '1' || query.dignore === 'true'
  const initialRawQuery = typeof query.dq === 'string' ? query.dq : ''
  return { filters, sort, groupBy, ignoreBlocked, initialRawQuery }
}

export function normalizeBlockedTagInput(raw: string): BlockedTag | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  const colon = trimmed.indexOf(':')
  const fullColon = trimmed.indexOf('：')
  const sep = colon > 0 && (fullColon < 0 || colon < fullColon) ? colon : fullColon
  if (sep > 0) {
    const rawNs = trimmed.slice(0, sep).trim().toLowerCase()
    const val = trimmed.slice(sep + 1).trim().toLowerCase()
    if (!val) return null
    const namespace = NAMESPACE_ALIASES[rawNs] ?? rawNs
    return { namespace, value: val }
  }
  return { namespace: 'other', value: trimmed.toLowerCase() }
}

export function parseBlockedTagsPref(raw: unknown): BlockedTag[] {
  if (!Array.isArray(raw)) return []
  const out: BlockedTag[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const ns = typeof (item as BlockedTag).namespace === 'string' ? (item as BlockedTag).namespace.trim().toLowerCase() : ''
    const val = typeof (item as BlockedTag).value === 'string' ? (item as BlockedTag).value.trim().toLowerCase() : ''
    if (!ns || !val) continue
    const key = `${ns}:${val}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ namespace: ns, value: val })
    }
  }
  return out
}

export function parsePreferredTranslatorsPref(raw: unknown): string[] {
  if (!Array.isArray(raw)) return []
  return [...new Set(raw.filter((x): x is string => typeof x === 'string' && x.trim().length > 0).map(x => x.trim()))]
}

export interface PrioritizedDoujinCard {
  book: DoujinBookCard
  preferredMatch: boolean
  otherVersionCount: number
}

function stripDoujinBrackets(raw: string): string {
  const cleaned = raw
    .replace(/\.[a-z0-9]{2,5}$/i, '')
    .replace(/(?:\[[^\]]*\]|\([^)]*\)|（[^）]*）|【[^】]*】)/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  return cleaned || raw.trim()
}

function workGroupKey(book: DoujinBookCard): string {
  const title = stripDoujinBrackets(book.title).toLowerCase()
  const circle = (book.circles[0] ?? book.authors[0] ?? '').trim().toLowerCase()
  const event = (book.event ?? '').trim().toLowerCase()
  return `${title}|${circle}|${event}`
}

export function applyPreferredTranslators(
  books: DoujinBookCard[],
  preferredTranslators: string[],
): PrioritizedDoujinCard[] {
  if (!preferredTranslators.length) {
    return books.map(book => ({ book, preferredMatch: false, otherVersionCount: 0 }))
  }
  const prefRank = new Map(preferredTranslators.map((name, idx) => [name.trim().toLowerCase(), idx]))
  const rankOf = (book: DoujinBookCard): number => {
    let best = Number.POSITIVE_INFINITY
    for (const tr of book.translators) {
      const rank = prefRank.get(tr.trim().toLowerCase())
      if (rank !== undefined && rank < best) best = rank
    }
    return best
  }

  const groups = new Map<string, DoujinBookCard[]>()
  const order: string[] = []
  for (const book of books) {
    const key = workGroupKey(book)
    const bucket = groups.get(key)
    if (bucket) {
      bucket.push(book)
    } else {
      groups.set(key, [book])
      order.push(key)
    }
  }

  const out: PrioritizedDoujinCard[] = []
  for (const key of order) {
    const bucket = groups.get(key)!
    if (bucket.length === 1) {
      const only = bucket[0]
      out.push({ book: only, preferredMatch: Number.isFinite(rankOf(only)), otherVersionCount: 0 })
      continue
    }
    let bestBook = bucket[0]
    let bestRank = rankOf(bestBook)
    for (let i = 1; i < bucket.length; i++) {
      const r = rankOf(bucket[i])
      if (r < bestRank) {
        bestRank = r
        bestBook = bucket[i]
      }
    }
    if (Number.isFinite(bestRank)) {
      out.push({
        book: bestBook,
        preferredMatch: true,
        otherVersionCount: bucket.length - 1,
      })
    } else {
      for (const item of bucket) {
        out.push({ book: item, preferredMatch: false, otherVersionCount: 0 })
      }
    }
  }
  return out
}

export interface TankoubonTocEntry {
  title: string
  magazine: string
  page: string
}

export function parseTankoubonToc(summary: string | null | undefined): TankoubonTocEntry[] {
  if (!summary) return []
  const lines = summary
    .split(/\r?\n/)
    .map(line => line.trim())
    .filter(Boolean)

  const entries: TankoubonTocEntry[] = []
  for (const line of lines) {
    if (/^(收录篇目|収録作品|目次|contents?)\s*[:：]?$/i.test(line)) continue
    const numbered = line.match(/^(?:\d+[.、)）]\s*|[-*•]\s*)(.+)$/)
    const hasPage = /\bp\.\s*\d+\b/i.test(line)
    if (!numbered && !hasPage) continue

    let body = (numbered ? numbered[1] : line).trim()
    let page = ''
    const pageMatch = body.match(/\s+(p\.\s*\d+)\s*$/i)
    if (pageMatch) {
      page = pageMatch[1].replace(/\s+/g, '')
      body = body.slice(0, pageMatch.index).trim()
    }
    let magazine = ''
    const magMatch = body.match(/\s*[（(]([^()（）]+)[)）]\s*$/)
    if (magMatch) {
      magazine = magMatch[1].trim()
      body = body.slice(0, magMatch.index).trim()
    }
    if (body) {
      entries.push({ title: body, magazine, page })
    }
  }
  return entries.length >= 2 ? entries : []
}

export function formatNamespaceLabel(ns: string): string {
  return NAMESPACE_LABELS[ns.toLowerCase()] ?? ns
}

export function formatFlagLabel(flag: string): string {
  return FLAG_LABELS[flag.toLowerCase()] ?? flag
}

export function formatEventKindLabel(kind: string): string {
  return EVENT_KIND_LABELS[kind.toLowerCase()] ?? kind
}

export function shortLanguageMark(language: string | null, languageZh: string | null): string {
  const src = (languageZh || language || '').trim()
  if (!src) return ''
  if (src.startsWith('中')) return '中'
  if (src.startsWith('日')) return '日'
  if (src.startsWith('英')) return '英'
  if (src.startsWith('韩') || src.startsWith('韓')) return '韩'
  return src.slice(0, 2)
}
