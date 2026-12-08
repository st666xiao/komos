import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  buildHeroSlides,
  buildTodayPicks,
  extractBookMaker,
  findSpreadPair,
  formatMastheadSay,
  formatRelativeTime,
  formatVersionBadge,
  groupArrivalsByDay,
} from './home-today.ts'

test('formatMastheadSay 格式化近 7 天新到与没读完，0 项省略', () => {
  assert.equal(formatMastheadSay(5, 3, 20), '近 7 天新到 5 本 · 3 本没读完')
  assert.equal(formatMastheadSay(40, 0, 52), '近 7 天新到 40+ 本')
  assert.equal(formatMastheadSay(0, 7, 10), '7 本没读完')
  assert.equal(formatMastheadSay(0, 0, 0), '')
})

test('formatRelativeTime 按本地自然日输出今天 / 昨天 / N 天前', () => {
  const now = new Date(2026, 11, 1, 15, 0, 0).getTime()
  const today = new Date(2026, 11, 1, 1, 0, 0).toISOString()
  const yesterday = new Date(2026, 10, 30, 23, 0, 0).toISOString()
  const fiveDays = new Date(2026, 10, 26, 10, 0, 0).toISOString()
  assert.equal(formatRelativeTime(today, now), '今天')
  assert.equal(formatRelativeTime(yesterday, now), '昨天')
  assert.equal(formatRelativeTime(fiveDays, now), '5 天前')
})

test('findSpreadPair 支持单张横向彩页，也支持相邻等高竖版彩页右到左拼跨页', () => {
  const singleWide = findSpreadPair([
    { n: 1, w: 1000, h: 1400, isColor: true, isAd: false },
    { n: 2, w: 2000, h: 1400, isColor: true, isAd: false },
  ])
  assert.deepEqual(singleWide, { pages: [2], isPair: false })

  // 偶数起头优先 (2,3)，且按日漫右到左顺序返回 [3, 2]
  const evenPair = findSpreadPair([
    { n: 1, w: 1000, h: 1400, isColor: true, isAd: false },
    { n: 2, w: 1000, h: 1400, isColor: true, isAd: false },
    { n: 3, w: 1000, h: 1410, isColor: true, isAd: false },
  ])
  assert.deepEqual(evenPair, { pages: [3, 2], isPair: true })

  // 高度相差 >= 3% 或包含黑白/广告页不拼跨页
  const mismatch = findSpreadPair([
    { n: 2, w: 1000, h: 1400, isColor: true, isAd: false },
    { n: 3, w: 1000, h: 1500, isColor: true, isAd: false },
    { n: 4, w: 1000, h: 1400, isColor: false, isAd: false },
    { n: 5, w: 1000, h: 1400, isColor: true, isAd: false },
  ])
  assert.equal(mismatch, undefined)
})

test('buildHeroSlides 优先收藏页与 A15 lead，去重并限制最多 4 条', () => {
  const makeBook = (id: string, title: string) => ({
    id,
    libraryId: 'lib1',
    seriesId: 's-' + id,
    name: title,
    seriesTitle: title,
    url: '/' + id,
    created: '2026-12-01T00:00:00Z',
    number: 1,
    sizeBytes: 1000,
    size: '1 KB',
    fileLastModified: '2026-12-01T00:00:00Z',
    oneshot: false,
    deleted: false,
    metadata: {
      title,
      summary: '',
      number: '1',
      numberSort: 1,
      releaseDate: null,
      isbn: '',
      authors: [],
      tags: [],
      links: [],
      titleLock: false,
      summaryLock: false,
      numberLock: false,
      numberSortLock: false,
      releaseDateLock: false,
      authorsLock: false,
      tagsLock: false,
      isbnLock: false,
      linksLock: false,
    },
    readProgress: null,
    media: { status: 'READY', mediaType: 'application/zip', pagesCount: 10, mediaProfile: 'DIVINA', epubDivinaCompatible: true },
  })
  const books = ['b1', 'b2', 'b3', 'b4', 'b5'].map(id => makeBook(id, id))
  const slides = buildHeroSlides({
    pins: [{ bookId: 'b1', page: 4, createdAt: '2026-12-01T00:00:00Z', width: 1000, height: 1400, isColor: true, isAdSuspect: false }],
    artLead: { bookId: 'b2', seriesId: 's-b2', page: 2, width: 1600, height: 1000, isColor: true, kind: 'wide' },
    artPool: [
      { bookId: 'b3', seriesId: 's-b3', page: 3, width: 1000, height: 1400, isColor: true, kind: 'page' },
      { bookId: 'b4', seriesId: 's-b4', page: 5, width: 1000, height: 1400, isColor: true, kind: 'page' },
      { bookId: 'b5', seriesId: 's-b5', page: 2, width: 1000, height: 1400, isColor: true, kind: 'page' },
    ],
    fallbackBooks: books,
    bookMap: new Map(books.map(b => [b.id, b])),
    canStreamPage: true,
    max: 4,
  })
  assert.equal(slides.length, 4)
  assert.equal(slides[0]?.sourceType, 'pin')
  assert.equal(slides[0]?.bookId, 'b1')
  assert.equal(slides[1]?.bookId, 'b2')
  assert.equal(slides[1]?.src, '/api/v1/books/b2/pages/2?contentNegotiation=false')
})

test('extractBookMaker 与 buildTodayPicks 正确提取作者并生成推荐理由', () => {
  const readBook = {
    id: 'r1',
    name: '[社团A (画师甲)] ReadBook',
    created: '2026-11-20T00:00:00Z',
    metadata: { title: 'ReadBook', authors: [{ name: '画师甲', role: 'writer' }], tags: ['纯爱'] },
    readProgress: { completed: true, page: 20, readDate: '2026-11-25T00:00:00Z' },
    media: { pagesCount: 20 },
  }
  const cand1 = {
    id: 'c1',
    name: '[社团A (画师甲)] Cand1',
    created: '2026-11-28T00:00:00Z',
    metadata: { title: 'Cand1', authors: [], tags: [] },
    readProgress: null,
    media: { pagesCount: 32 },
  }
  const cand2 = {
    id: 'c2',
    name: 'Cand2',
    created: '2026-11-29T00:00:00Z',
    metadata: { title: 'Cand2', authors: [{ name: '画师乙', role: 'penciller' }], tags: [] },
    readProgress: null,
    media: { pagesCount: 24 },
  }
  assert.equal(extractBookMaker(cand1 as never)?.name, '画师甲')
  assert.equal(extractBookMaker(cand2 as never)?.name, '画师乙')

  const picks = buildTodayPicks({
    unreadBooks: [cand1 as never, cand2 as never],
    readBooks: [readBook as never],
    ratings: { c2: { eh: 4.5 } },
    titles: { books: {}, series: {} },
    now: new Date(2026, 11, 1).getTime(),
    daySeed: 20261201,
  })
  assert.equal(picks.length, 2)
  const p1 = picks.find(p => p.book.id === 'c1')
  const p2 = picks.find(p => p.book.id === 'c2')
  assert.ok(p1?.reason.includes('画师甲'))
  assert.equal(p1?.metaLine, '画师甲 · 32 页')
  assert.ok(p2?.reason.includes('4.50'))
})

test('groupArrivalsByDay 按今天/昨天/本周/更早分组并统计数量', () => {
  const now = new Date(2026, 11, 1, 18, 0, 0).getTime()
  const books = [
    { id: '1', created: new Date(2026, 11, 1, 10, 0, 0).toISOString() },
    { id: '2', created: new Date(2026, 10, 30, 10, 0, 0).toISOString() },
    { id: '3', created: new Date(2026, 10, 27, 10, 0, 0).toISOString() },
    { id: '4', created: new Date(2026, 10, 10, 10, 0, 0).toISOString() },
  ]
  const groups = groupArrivalsByDay(books as never[], now, 4, 50)
  assert.equal(groups.length, 3)
  assert.deepEqual(
    groups.map(g => [g.key, g.label, g.books.length, g.more]),
    [
      ['today', '今天', 1, false],
      ['yesterday', '昨天', 1, false],
      ['week', '本周', 1, true],
    ],
  )
})

test('formatVersionBadge 格式化版本合并标记', () => {
  assert.equal(formatVersionBadge(1), '')
  assert.equal(formatVersionBadge(3), '另有 2 个版本')
})

test('buildHeroSlides 不为没有图片页的 EPUB 取旁边两页', () => {
  const slides = (epubDivinaCompatible: boolean) => buildHeroSlides({
    pins: [], artLead: null, artPool: [], bookMap: new Map(), canStreamPage: true,
    fallbackBooks: [{ id: 'novel', deleted: false, media: { pagesCount: 40, mediaProfile: 'EPUB', epubDivinaCompatible } }] as never,
  })
  assert.deepEqual(slides(false)[0]!.companionPages, [])
  assert.deepEqual(slides(true)[0]!.companionPages, [2, 3])
})
