import type { Book } from '../api/books'
import type { BookRating, DisplayTitles } from '../api/ext'
import type { HomeArtItem } from '../api/home'
import type { PinnedPage } from '../api/personal'
import { parseTitleInfo } from './title.ts'

export interface PageMetric {
  n: number
  w: number
  h: number
  isColor: boolean
  isAd: boolean
}

export interface SpreadResult {
  pages: number[]
  isPair: boolean
}

export interface HeroSlide {
  key: string
  bookId: string
  book: Book
  sourceType: 'pin' | 'art' | 'cover'
  src: string
  page?: number
  pairPages?: [number, number]
  companionPages: number[]
  isCover: boolean
  isColor: boolean
  kind: 'wide' | 'page'
  width: number
  height: number
}

export interface TodayPickCandidate {
  book: Book
  metaLine: string
  reason: string
  score: number
}

export interface ArrivalGroup {
  key: 'today' | 'yesterday' | 'week' | 'earlier'
  label: string
  dateLabel: string
  books: Book[]
  more: boolean
}

export interface MakerExtract {
  name: string
  role: 'artist' | 'circle' | 'author'
}

const DAY_MS = 86_400_000

function hash(key: string) {
  let h = 2166136261
  for (let i = 0; i < key.length; i++) h = Math.imul(h ^ key.charCodeAt(i), 16777619)
  return Math.abs(h) >>> 0
}

function localDayStart(ms: number) {
  const d = new Date(ms)
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()
}

export function formatMastheadSay(newThisWeek: number, unfinished: number, totalLatest = 0): string {
  const parts: string[] = []
  if (newThisWeek > 0) {
    const label = newThisWeek >= 40 && totalLatest > 40 ? '40+' : String(newThisWeek)
    parts.push(`近 7 天新到 ${label} 本`)
  }
  if (unfinished > 0) parts.push(`${unfinished} 本没读完`)
  return parts.join(' · ')
}

export function formatRelativeTime(iso: string | undefined, nowMs = Date.now()): string {
  if (!iso) return ''
  const ts = new Date(iso).getTime()
  if (!Number.isFinite(ts)) return ''
  const diffDays = Math.max(0, Math.round((localDayStart(nowMs) - localDayStart(ts)) / DAY_MS))
  if (diffDays === 0) return '今天'
  if (diffDays === 1) return '昨天'
  return `${diffDays} 天前`
}

/**
 * 找彩色跨页（前 8 页）：
 * 1. 先找单张横向非广告彩页（w > h * 1.2）
 * 2. 否则找相邻两张等高竖版非广告彩页（|h1 - h2| / h1 < 0.03），偶数起头优先，返回从右到左 [p+1, p]
 */
export function findSpreadPair(pages: readonly PageMetric[]): SpreadResult | undefined {
  const ordered = [...pages].sort((a, b) => a.n - b.n)
  const single = ordered.find(p => p.isColor && !p.isAd && p.w > p.h * 1.2)
  if (single) return { pages: [single.n], isPair: false }

  const byNum = new Map(ordered.map(p => [p.n, p]))
  const starts = [
    ...ordered.filter(p => p.n % 2 === 0),
    ...ordered.filter(p => p.n % 2 === 1),
  ]
  for (const p of starts) {
    const next = byNum.get(p.n + 1)
    if (!next) continue
    if (!p.isColor || p.isAd || !next.isColor || next.isAd) continue
    if (!(p.h > p.w && next.h > next.w)) continue
    if (p.h > 0 && Math.abs(p.h - next.h) / p.h < 0.03) {
      return { pages: [next.n, p.n], isPair: true }
    }
  }
  return undefined
}

export function buildHeroSlides(params: {
  pins: readonly PinnedPage[]
  artLead: HomeArtItem | null
  artPool: readonly HomeArtItem[]
  fallbackBooks: readonly Book[]
  bookMap: ReadonlyMap<string, Book>
  canStreamPage: boolean
  max?: number
}): HeroSlide[] {
  const max = params.max ?? 4
  const slides: HeroSlide[] = []
  const seenBooks = new Set<string>()
  const pageThumb = (id: string, page: number) => `/api/v1/books/${encodeURIComponent(id)}/pages/${page}/thumbnail`
  const fullPage = (id: string, page: number) => `/api/v1/books/${encodeURIComponent(id)}/pages/${page}?contentNegotiation=false`
  const coverThumb = (id: string) => `/api/v1/books/${encodeURIComponent(id)}/thumbnail`

  const companionFor = (book: Book, excludePage?: number) => {
    if (book.media.mediaProfile === 'EPUB' && !book.media.epubDivinaCompatible) return []
    const total = book.media.pagesCount || 0
    const out: number[] = []
    for (const p of [1, 2, 3, 4]) {
      if (p <= total && p !== excludePage && out.length < 2) out.push(p)
    }
    return out
  }

  for (const pin of params.pins) {
    if (slides.length >= max) break
    const book = params.bookMap.get(pin.bookId)
    if (!book || book.deleted || seenBooks.has(book.id)) continue
    seenBooks.add(book.id)
    const wide = (pin.width ?? 0) > (pin.height ?? 0) * 1.2
    slides.push({
      key: `pin:${pin.bookId}:${pin.page}`,
      bookId: book.id,
      book,
      sourceType: 'pin',
      src: wide && params.canStreamPage ? fullPage(book.id, pin.page) : pageThumb(book.id, pin.page),
      page: pin.page,
      companionPages: companionFor(book, pin.page),
      isCover: false,
      isColor: Boolean(pin.isColor),
      kind: wide ? 'wide' : 'page',
      width: pin.width || 960,
      height: pin.height || 640,
    })
  }

  const artCandidates = [
    ...(params.artLead ? [params.artLead] : []),
    ...params.artPool,
  ]
  for (const item of artCandidates) {
    if (slides.length >= max) break
    const book = params.bookMap.get(item.bookId)
    if (!book || book.deleted || seenBooks.has(book.id)) continue
    seenBooks.add(book.id)
    slides.push({
      key: `art:${item.bookId}:${item.page}`,
      bookId: book.id,
      book,
      sourceType: 'art',
      src: item.kind === 'wide' && params.canStreamPage ? fullPage(book.id, item.page) : pageThumb(book.id, item.page),
      page: item.page,
      companionPages: companionFor(book, item.page),
      isCover: false,
      isColor: item.isColor,
      kind: item.kind,
      width: item.width || 960,
      height: item.height || 640,
    })
  }

  for (const book of params.fallbackBooks) {
    if (slides.length >= max) break
    if (book.deleted || seenBooks.has(book.id)) continue
    seenBooks.add(book.id)
    slides.push({
      key: `cover:${book.id}`,
      bookId: book.id,
      book,
      sourceType: 'cover',
      src: coverThumb(book.id),
      companionPages: companionFor(book, 1),
      isCover: true,
      isColor: false,
      kind: 'page',
      width: 960,
      height: 640,
    })
  }

  return slides
}

export function extractBookMaker(book: Pick<Book, 'name' | 'metadata'>): MakerExtract | undefined {
  const author = book.metadata.authors?.find(a => a.name.trim())
  const parsed = parseTitleInfo(book.name || book.metadata.title || '')
  if (parsed?.artist) return { name: parsed.artist, role: 'artist' }
  if (author) return { name: author.name.trim(), role: 'author' }
  if (parsed?.group) return { name: parsed.group, role: 'circle' }
  return undefined
}

const ROLE_TEXT: Record<MakerExtract['role'], string> = {
  artist: '画师',
  circle: '社团',
  author: '作者',
}

export function buildTodayPicks(params: {
  unreadBooks: readonly Book[]
  readBooks: readonly Book[]
  ratings: Readonly<Record<string, BookRating>>
  titles: DisplayTitles
  now?: number
  daySeed: number
  excludeBookId?: string
  max?: number
}): TodayPickCandidate[] {
  const now = params.now ?? Date.now()
  const max = params.max ?? 8
  const readByMaker = new Map<string, string>()
  const readByTag = new Map<string, string>()

  const bookLabel = (b: Book) => params.titles.books[b.id]?.zh?.trim() || b.metadata.title || b.name
  for (const b of params.readBooks) {
    const maker = extractBookMaker(b)
    if (maker && !readByMaker.has(maker.name)) readByMaker.set(maker.name, bookLabel(b))
    for (const tag of b.metadata.tags ?? []) {
      if (tag && !readByTag.has(tag)) readByTag.set(tag, bookLabel(b))
    }
  }

  const seenSeries = new Set<string>()
  const scored: TodayPickCandidate[] = []

  for (const book of params.unreadBooks) {
    if (book.deleted || book.id === params.excludeBookId) continue
    if (book.seriesId) {
      if (seenSeries.has(book.seriesId)) continue
      seenSeries.add(book.seriesId)
    }

    const maker = extractBookMaker(book)
    const pagesCount = book.media?.pagesCount ?? 0
    const metaParts: string[] = []
    if (maker) metaParts.push(maker.name)
    if (pagesCount > 0) metaParts.push(`${pagesCount} 页`)
    const metaLine = metaParts.join(' · ')

    const rating = params.ratings[book.id]
    const eh = typeof rating?.eh === 'number' && Number.isFinite(rating.eh) ? rating.eh : undefined
    const matchedMakerTitle = maker ? readByMaker.get(maker.name) : undefined
    const matchedTag = (book.metadata.tags ?? []).find(tag => readByTag.has(tag))

    let reason = ''
    let linkBoost = 0
    if (matchedMakerTitle && maker) {
      reason = `推给你，因为你读过「${matchedMakerTitle}」，同一位${ROLE_TEXT[maker.role]} ${maker.name}`
      linkBoost = 0.35
    } else if (matchedTag) {
      reason = `和你读过的「${readByTag.get(matchedTag)}」同为「${matchedTag}」`
      linkBoost = 0.35
    } else if (eh !== undefined && eh >= 4.0) {
      reason = `E 站评分 ${eh.toFixed(2)}，你还没读过`
    } else {
      const createdMs = new Date(book.created).getTime()
      const days = Number.isFinite(createdMs) ? Math.max(0, Math.round((localDayStart(now) - localDayStart(createdMs)) / DAY_MS)) : 0
      reason = days > 0 ? `入库 ${days} 天，还没翻开过` : '今天刚入库'
    }

    const repScore = eh !== undefined ? Math.min(1, eh / 5) : 0.4
    const jitter = (hash(`${params.daySeed}:${book.id}`) % 300) / 1000
    scored.push({
      book,
      metaLine,
      reason,
      score: repScore + linkBoost + jitter,
    })
  }

  return scored
    .sort((a, b) => b.score - a.score || a.book.id.localeCompare(b.book.id))
    .slice(0, max)
}

export function groupArrivalsByDay(
  books: readonly Book[],
  nowMs = Date.now(),
  fetchedLimit = 40,
  totalElements = books.length,
): ArrivalGroup[] {
  const todayStart = localDayStart(nowMs)
  const formatDay = (ms: number) => {
    const d = new Date(ms)
    return `${String(d.getMonth() + 1).padStart(2, '0')}.${String(d.getDate()).padStart(2, '0')}`
  }

  const buckets: Record<ArrivalGroup['key'], { label: string; dateLabel: string; books: Book[] }> = {
    today: { label: '今天', dateLabel: formatDay(todayStart), books: [] },
    yesterday: { label: '昨天', dateLabel: formatDay(todayStart - DAY_MS), books: [] },
    week: { label: '本周', dateLabel: '近 7 天', books: [] },
    earlier: { label: '更早', dateLabel: '更早入库', books: [] },
  }

  for (const book of books) {
    const createdMs = new Date(book.created).getTime()
    const diffDays = Number.isFinite(createdMs)
      ? Math.max(0, Math.round((todayStart - localDayStart(createdMs)) / DAY_MS))
      : 999
    if (diffDays === 0) buckets.today.books.push(book)
    else if (diffDays === 1) buckets.yesterday.books.push(book)
    else if (diffDays <= 7) buckets.week.books.push(book)
    else buckets.earlier.books.push(book)
  }

  const order: ArrivalGroup['key'][] = ['today', 'yesterday', 'week', 'earlier']
  const nonEmpty = order
    .filter(k => buckets[k].books.length > 0)
    .slice(0, 3)
    .map(key => ({
      key,
      label: buckets[key].label,
      dateLabel: buckets[key].dateLabel,
      books: buckets[key].books.slice(0, 8),
      more: false,
    }))

  if (nonEmpty.length > 0 && books.length >= fetchedLimit && totalElements > fetchedLimit) {
    nonEmpty[nonEmpty.length - 1]!.more = true
  }
  return nonEmpty
}

export function formatVersionBadge(versionCount: number): string {
  return versionCount > 1 ? `另有 ${versionCount - 1} 个版本` : ''
}
