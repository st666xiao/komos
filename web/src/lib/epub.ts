export const ANNOTATION_LIMIT = 5000

export const epubThemes = ['ink', 'paper', 'sepia', 'auto'] as const
export const epubColumns = ['auto', 'single', 'spread'] as const
export const epubFlows = ['paginated', 'scroll'] as const
export const epubVerticals = ['auto', 'on', 'off'] as const
export const epubPageTurns = ['tap', 'buttons', 'both'] as const
export const epubFooterDisplays = ['chapter', 'position'] as const
export const epubFontMin = 14
export const epubFontMax = 28
export const highlightColors = ['red', 'gold', 'green', 'blue'] as const

export type EpubTheme = typeof epubThemes[number]
export type EpubColumns = typeof epubColumns[number]
export type EpubFlow = typeof epubFlows[number]
export type EpubVertical = typeof epubVerticals[number]
export type EpubPageTurn = typeof epubPageTurns[number]
export type EpubFooterDisplay = typeof epubFooterDisplays[number]
export type HighlightColor = typeof highlightColors[number]

export const epubDefaults = {
  theme: 'auto' as EpubTheme,
  fontFamily: 'serif',
  fontSize: 19,
  lineHeight: 1.9,
  margin: 64,
  columns: 'auto' as EpubColumns,
  flow: 'paginated' as EpubFlow,
  vertical: 'auto' as EpubVertical,
  pageTurn: 'tap' as EpubPageTurn,
  footerDisplay: 'position' as EpubFooterDisplay,
  respectPublisherStyles: true,
}

export type EpubReaderSettings = typeof epubDefaults

export interface EpubPosition {
  href: string
  type: string
  koboSpan?: string
  locations: {
    position: number
    progression: number
    totalProgression: number
  }
}

export interface RawWebPubLink {
  href?: string
  type?: string
  title?: string
  rel?: string | string[]
  children?: RawWebPubLink[]
}

export interface RawWebPubManifest {
  metadata: {
    title?: string
    language?: string | string[]
    readingProgression?: string
    pageProgressionDirection?: 'rtl' | 'ltr'
    rendition?: { layout?: string }
  }
  links?: RawWebPubLink[]
  readingOrder: RawWebPubLink[]
  resources?: RawWebPubLink[]
  toc?: RawWebPubLink[]
  landmarks?: RawWebPubLink[]
  pageList?: RawWebPubLink[]
}

export interface EpubLocator {
  href: string
  type: string
  title?: string
  locations: {
    position?: number
    progression?: number
    totalProgression?: number
    fragments?: string[]
  }
  text?: {
    before?: string
    highlight?: string
    after?: string
  }
}

export interface EpubAnnotation {
  id: string
  kind: 'bookmark' | 'highlight'
  color: HighlightColor
  quote: string
  note: string
  chapterTitle: string
  createdAt: string
  locator: EpubLocator
}

export interface EpubSearchHit {
  id: string
  href: string
  type: string
  chapterTitle: string
  position: number
  progression: number
  before: string
  match: string
  after: string
}

function choice<T>(values: readonly T[], value: unknown, fallback: T): T {
  return values.find(item => item === value) ?? fallback
}

export function epubSettings(value: unknown): EpubReaderSettings {
  const data = value && typeof value === 'object' ? value as Partial<EpubReaderSettings> : {}
  const fontSize = typeof data.fontSize === 'number' && Number.isFinite(data.fontSize) && data.fontSize >= epubFontMin && data.fontSize <= epubFontMax
    ? Math.round(data.fontSize)
    : epubDefaults.fontSize
  const lineHeight = typeof data.lineHeight === 'number' && Number.isFinite(data.lineHeight) && data.lineHeight >= 1.4 && data.lineHeight <= 2.4
    ? Math.round(data.lineHeight * 10) / 10
    : epubDefaults.lineHeight
  const margin = typeof data.margin === 'number' && Number.isFinite(data.margin) && data.margin >= 16 && data.margin <= 120
    ? Math.round(data.margin)
    : epubDefaults.margin
  const fontFamily = typeof data.fontFamily === 'string' && data.fontFamily.trim()
    ? data.fontFamily.trim().slice(0, 128)
    : epubDefaults.fontFamily
  return {
    theme: choice(epubThemes, data.theme, epubDefaults.theme),
    fontFamily,
    fontSize,
    lineHeight,
    margin,
    columns: choice(epubColumns, data.columns, epubDefaults.columns),
    flow: choice(epubFlows, data.flow, epubDefaults.flow),
    vertical: choice(epubVerticals, data.vertical, epubDefaults.vertical),
    pageTurn: choice(epubPageTurns, data.pageTurn, epubDefaults.pageTurn),
    footerDisplay: choice(epubFooterDisplays, data.footerDisplay, epubDefaults.footerDisplay),
    respectPublisherStyles: choice([true, false], data.respectPublisherStyles, epubDefaults.respectPublisherStyles),
  }
}

export function isCjkLanguage(language?: string | string[] | null): boolean {
  const values = Array.isArray(language) ? language : language ? [language] : []
  return values.some(tag => /^(zh|ja|ko)\b/i.test(tag.trim()))
}

export function resolveVertical(pref: EpubVertical, isCjk: boolean, declaredVertical: boolean): boolean {
  if (!isCjk) return false
  if (pref === 'on') return true
  if (pref === 'off') return false
  return declaredVertical
}

export function epubReadingRtl(metadata: RawWebPubManifest['metadata'], vertical: boolean) {
  return vertical || (metadata.pageProgressionDirection ?? metadata.readingProgression) === 'rtl'
}

export function chapterPageNumbers(offset: number, extent: number, viewport: number) {
  if (viewport <= 0 || extent <= viewport + 1) return { page: 1, total: 1 }
  const total = Math.ceil((extent - 1) / viewport)
  const distance = Math.abs(offset)
  const page = distance >= extent - viewport - 1 ? total : Math.min(total, Math.round(distance / viewport) + 1)
  return { page, total }
}

export function effectiveFlow(flow: EpubFlow, columns: EpubColumns, vertical: boolean) {
  if (vertical) {
    return {
      scroll: true,
      flow: 'scroll' as EpubFlow,
      flowDisabled: true,
      columnsDisabled: true,
      columnCount: null as number | null,
    }
  }
  const scroll = flow === 'scroll'
  return {
    scroll,
    flow,
    flowDisabled: false,
    columnsDisabled: scroll,
    columnCount: scroll ? null : columns === 'single' ? 1 : columns === 'spread' ? 2 : null,
  }
}

export function normalizeResourceHref(href: string, bookId: string): string {
  const encodedId = encodeURIComponent(bookId)
  const prefixes = [
    `/api/v1/books/${encodedId}/resource/`,
    `/api/v1/books/${bookId}/resource/`,
  ]
  let pathname = href
  let suffix = ''
  if (/^https?:\/\//i.test(href)) {
    try {
      const parsed = new URL(href)
      pathname = parsed.pathname
      suffix = parsed.search + parsed.hash
    } catch {
      return href
    }
  } else {
    const cut = href.search(/[?#]/)
    if (cut >= 0) {
      pathname = href.slice(0, cut)
      suffix = href.slice(cut)
    }
  }
  for (const prefix of prefixes) {
    if (pathname.startsWith(prefix)) {
      return pathname.slice(prefix.length) + suffix
    }
  }
  const generic = /^\/api\/v1\/books\/[^/]+\/resource\/(.+)$/.exec(pathname)
  if (generic) return generic[1] + suffix
  return href
}

function normalizeLinkTree(links: RawWebPubLink[] | undefined, bookId: string): RawWebPubLink[] | undefined {
  if (!links) return undefined
  return links.map(link => ({
    ...link,
    ...(link.href ? { href: normalizeResourceHref(link.href, bookId) } : {}),
    ...(link.children ? { children: normalizeLinkTree(link.children, bookId) } : {}),
  }))
}

function normalizeNonResourceHref(href: string): string {
  if (/^https?:\/\//i.test(href)) {
    try {
      const parsed = new URL(href)
      return parsed.pathname + parsed.search + parsed.hash
    } catch {
      return href
    }
  }
  return href
}

export function normalizeManifestForReadium(
  raw: RawWebPubManifest,
  bookId: string,
  origin: string,
  readingProgressionOverride?: string,
) {
  const encodedId = encodeURIComponent(bookId)
  const cleanOrigin = origin.replace(/\/$/, '')
  const selfHref = `${cleanOrigin}/api/v1/books/${encodedId}/resource/manifest.json`
  const otherLinks = (raw.links ?? [])
    .filter(link => link.rel !== 'self' && !(Array.isArray(link.rel) && link.rel.includes('self')))
    .map(link => ({
      ...link,
      ...(link.href ? { href: normalizeNonResourceHref(link.href) } : {}),
    }))

  return {
    ...raw,
    metadata: {
      ...raw.metadata,
      ...(readingProgressionOverride ? { readingProgression: readingProgressionOverride } : {}),
    },
    links: [
      { rel: 'self', href: selfHref, type: 'application/webpub+json' },
      ...otherLinks,
    ],
    readingOrder: normalizeLinkTree(raw.readingOrder, bookId) ?? [],
    resources: (raw.resources ?? []).map(item => {
      if (!item.href) return item
      const normalized = normalizeResourceHref(item.href, bookId)
      return {
        ...item,
        href: normalized === item.href ? normalizeNonResourceHref(item.href) : normalized,
      }
    }),
    ...(raw.toc ? { toc: normalizeLinkTree(raw.toc, bookId) } : {}),
    ...(raw.landmarks ? { landmarks: normalizeLinkTree(raw.landmarks, bookId) } : {}),
    ...(raw.pageList ? { pageList: normalizeLinkTree(raw.pageList, bookId) } : {}),
  }
}

function cleanHref(href: string): string {
  const hash = href.indexOf('#')
  return hash >= 0 ? href.slice(0, hash) : href
}

interface PositionIndex {
  byHref: Map<string, EpubPosition[]>
  byPosition: Map<number, EpubPosition>
}

const positionIndexCache = new WeakMap<EpubPosition[], PositionIndex>()

function getPositionIndex(positions: EpubPosition[]): PositionIndex {
  const cached = positionIndexCache.get(positions)
  if (cached) return cached

  const byHref = new Map<string, EpubPosition[]>()
  const byPosition = new Map<number, EpubPosition>()

  for (const item of positions) {
    const clean = cleanHref(item.href)
    let bucket = byHref.get(clean)
    if (!bucket) {
      bucket = [item]
      byHref.set(clean, bucket)
    } else {
      bucket.push(item)
    }
    if (!byPosition.has(item.locations.position)) {
      byPosition.set(item.locations.position, item)
    }
  }

  for (const bucket of byHref.values()) {
    if (bucket.length < 2) continue
    let sorted = true
    for (let i = 1; i < bucket.length; i++) {
      if (bucket[i].locations.progression < bucket[i - 1].locations.progression) {
        sorted = false
        break
      }
    }
    if (!sorted) {
      bucket.sort((a, b) => a.locations.progression - b.locations.progression)
    }
  }

  const index = { byHref, byPosition }
  positionIndexCache.set(positions, index)
  return index
}

export function locatorToPosition(positions: EpubPosition[], href: string, progression = 0): number {
  const matches = getPositionIndex(positions).byHref.get(cleanHref(href))
  if (!matches?.length) return positions[0]?.locations.position ?? 1
  const clamped = Math.max(0, Math.min(1, Number.isFinite(progression) ? progression : 0))
  const threshold = clamped + 1e-6
  let lo = 0
  let hi = matches.length - 1
  let ans = 0
  while (lo <= hi) {
    const mid = (lo + hi) >> 1
    if (matches[mid].locations.progression <= threshold) {
      ans = mid
      lo = mid + 1
    } else {
      hi = mid - 1
    }
  }
  return matches[ans].locations.position
}

export function positionToLocator(positions: EpubPosition[], position: number): EpubPosition | undefined {
  if (!positions.length) return undefined
  const index = Math.max(0, Math.min(positions.length - 1, Math.round(position) - 1))
  if (positions[index]?.locations.position === position) return positions[index]
  return getPositionIndex(positions).byPosition.get(position) ?? positions[index]
}

export function clampProgressionForBackend(positions: EpubPosition[], href: string, progression: number): number {
  const matches = getPositionIndex(positions).byHref.get(cleanHref(href))
  const raw = Math.max(0, Math.min(1, Number.isFinite(progression) ? progression : 0))
  if (!matches?.length) return raw
  const min = matches[0].locations.progression
  const max = matches[matches.length - 1].locations.progression
  return Math.max(min, Math.min(max, raw))
}

/**
 * 当前屏已到全书末尾。阅读器按屏首算章内位置，末章只有一屏、或滚动到底时都到不了最后一个
 * position，后端就永远判不了读完，所以另看屏尾。range 与 locator 对不上说明是换位前的旧值。
 */
export function atBookEnd(
  positions: EpubPosition[],
  href: string,
  progression: number | undefined,
  range: { start: number; end: number } | undefined,
): boolean {
  const last = positions[positions.length - 1]
  return !!last && !!range && cleanHref(last.href) === cleanHref(href)
    && range.start === progression && range.end >= 0.999
}

export function tocMarkers(toc: RawWebPubLink[] | undefined, positions: EpubPosition[]) {
  if (!toc?.length || !positions.length) return []
  const total = positions.length
  const { byHref } = getPositionIndex(positions)
  const seen = new Set<string>()
  const markers: { title: string; href: string; position: number; ratio: number }[] = []
  for (const entry of toc) {
    if (!entry.href || !entry.title?.trim()) continue
    const clean = cleanHref(entry.href)
    if (seen.has(clean)) continue
    seen.add(clean)
    const first = byHref.get(clean)?.[0]
    if (!first) continue
    const position = first.locations.position
    markers.push({
      title: entry.title.trim(),
      href: entry.href,
      position,
      ratio: total <= 1 ? 0 : (position - 1) / (total - 1),
    })
  }
  return markers
}

export function buildTocTitleMap(toc: RawWebPubLink[] | undefined): Map<string, string> {
  const map = new Map<string, string>()
  if (!toc?.length) return map
  const walk = (links: RawWebPubLink[]) => {
    for (const link of links) {
      if (link.href && link.title) {
        const clean = cleanHref(link.href)
        if (!map.has(clean)) map.set(clean, link.title)
      }
      if (link.children?.length) walk(link.children)
    }
  }
  walk(toc)
  return map
}

export function sampleRulerMarkers<T extends { ratio: number }>(markers: T[], maxCount = 24): T[] {
  if (markers.length <= maxCount) return markers
  const minGap = 1 / 20
  const sampled: T[] = [markers[0]]
  let lastRatio = markers[0].ratio
  for (let i = 1; i < markers.length; i++) {
    const marker = markers[i]
    if (marker.ratio - lastRatio >= minGap) {
      sampled.push(marker)
      lastRatio = marker.ratio
    }
  }
  return sampled
}

export function parseAnnotations(value: unknown): EpubAnnotation[] {
  if (!Array.isArray(value)) return []
  const valid: EpubAnnotation[] = []
  for (const item of value) {
    if (!item || typeof item !== 'object') continue
    const candidate = item as Partial<EpubAnnotation> & { t?: unknown; k?: unknown }
    const kind = candidate.kind === 'bookmark' || candidate.kind === 'highlight'
      ? candidate.kind
      : candidate.k === 'b'
        ? 'bookmark'
        : candidate.k === 'h'
          ? 'highlight'
          : undefined
    if (
      typeof candidate.id !== 'string' || !candidate.id
      || !kind
      || !candidate.locator || typeof candidate.locator.href !== 'string'
    ) continue
    const createdAt = typeof candidate.createdAt === 'string'
      ? candidate.createdAt
      : typeof candidate.t === 'number' && Number.isFinite(candidate.t)
        ? new Date(candidate.t * 1000).toISOString()
        : new Date(0).toISOString()
    valid.push({
      id: candidate.id,
      kind,
      color: choice(highlightColors, candidate.color, 'red'),
      quote: typeof candidate.quote === 'string' ? candidate.quote.slice(0, 600) : '',
      note: typeof candidate.note === 'string' ? candidate.note.slice(0, 600) : '',
      chapterTitle: typeof candidate.chapterTitle === 'string' ? candidate.chapterTitle.slice(0, 120) : '',
      createdAt,
      locator: {
        ...candidate.locator,
        type: typeof candidate.locator.type === 'string' && candidate.locator.type ? candidate.locator.type : 'application/xhtml+xml',
      },
    })
  }
  return valid.sort((a, b) => b.createdAt.localeCompare(a.createdAt))
}

export function upsertAnnotation(list: EpubAnnotation[], item: EpubAnnotation): EpubAnnotation[] {
  const next = list.filter(existing => existing.id !== item.id)
  next.unshift(item)
  return next
}

export function removeAnnotation(list: EpubAnnotation[], id: string): EpubAnnotation[] {
  return list.filter(item => item.id !== id)
}

export function updateAnnotationNote(list: EpubAnnotation[], id: string, note: string): EpubAnnotation[] {
  return list.map(item => (item.id === id ? { ...item, note: note.slice(0, 600) } : item))
}

export function searchChapterText(
  text: string,
  chapterTitle: string,
  href: string,
  mediaType: string,
  query: string,
  positions: EpubPosition[],
  maxPerChapter = 20,
): EpubSearchHit[] {
  const needle = query.trim()
  if (!needle || !text) return []
  const normalized = text.replace(/\s+/g, ' ')
  const lower = normalized.toLowerCase()
  const needleLower = needle.toLowerCase()
  const hits: EpubSearchHit[] = []
  let index = 0
  while (hits.length < maxPerChapter) {
    const found = lower.indexOf(needleLower, index)
    if (found < 0) break
    const start = Math.max(0, found - 28)
    const end = Math.min(normalized.length, found + needle.length + 28)
    const progression = normalized.length > 0 ? found / normalized.length : 0
    const position = locatorToPosition(positions, href, progression)
    hits.push({
      id: `${href}:${found}`,
      href,
      type: mediaType,
      chapterTitle,
      position,
      progression,
      before: (start > 0 ? '…' : '') + normalized.slice(start, found),
      match: normalized.slice(found, found + needle.length),
      after: normalized.slice(found + needle.length, end) + (end < normalized.length ? '…' : ''),
    })
    index = found + Math.max(1, needle.length)
  }
  return hits
}

export function verticalScrollStep(
  metrics: { scrollLeft: number; scrollWidth: number; clientWidth: number; verticalLR?: boolean },
  delta: 1 | -1,
): { action: 'scroll'; targetLeft: number } | { action: 'chapter'; delta: 1 | -1 } {
  const maxScroll = Math.max(0, metrics.scrollWidth - metrics.clientWidth)
  const step = Math.max(120, Math.round(metrics.clientWidth * 0.9))
  const current = Math.abs(metrics.scrollLeft)
  if (maxScroll <= 4) {
    return { action: 'chapter', delta }
  }
  if (delta > 0) {
    if (current >= maxScroll - 4) return { action: 'chapter', delta: 1 }
    const nextAbs = Math.min(maxScroll, current + step)
    return { action: 'scroll', targetLeft: metrics.verticalLR ? nextAbs : -nextAbs }
  }
  if (current <= 4) return { action: 'chapter', delta: -1 }
  const nextAbs = Math.max(0, current - step)
  return { action: 'scroll', targetLeft: metrics.verticalLR ? nextAbs : -nextAbs }
}

