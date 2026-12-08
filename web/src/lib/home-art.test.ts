import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  artBadgeKey,
  formatLocalDay,
  resolveHomeLead,
  selectArtPoolItems,
} from './home-art.ts'

test('formatLocalDay 按本地日期输出 YYYY-MM-DD', () => {
  const d = new Date(2026, 11, 1, 23, 45, 0)
  assert.equal(formatLocalDay(d), '2026-12-01')
  const jan = new Date(2026, 0, 5, 0, 5, 0)
  assert.equal(formatLocalDay(jan), '2026-01-05')
})

test('resolveHomeLead 优先级为 收藏页 > 全库彩页/跨页 > 封面', () => {
  const book = { id: 'b1' } as never
  const pin = {
    bookId: 'b1',
    page: 5,
    createdAt: '2026-12-01T00:00:00Z',
    width: 1200,
    height: 800,
    isColor: true,
    isAdSuspect: false,
  }
  const wideArt = {
    bookId: 'b2',
    seriesId: 's2',
    page: 3,
    width: 1600,
    height: 1000,
    isColor: true,
    kind: 'wide' as const,
  }
  const singleArt = {
    bookId: 'b3',
    seriesId: 's3',
    page: 2,
    width: 800,
    height: 1200,
    isColor: true,
    kind: 'page' as const,
  }

  const fromPin = resolveHomeLead({ featuredPin: pin, artLead: wideArt, leadBook: book, canStreamPage: true })
  assert.equal(fromPin?.sourceType, 'pin')
  assert.equal(fromPin?.src, '/api/v1/books/b1/pages/5/thumbnail')
  assert.equal(fromPin?.page, 5)
  assert.equal(fromPin?.isCover, false)

  const fromWide = resolveHomeLead({
    featuredPin: undefined,
    artLead: wideArt,
    leadBook: { id: 'b2' } as never,
    canStreamPage: true,
  })
  assert.equal(fromWide?.sourceType, 'art')
  assert.equal(fromWide?.src, '/api/v1/books/b2/pages/3?contentNegotiation=false')
  assert.equal(fromWide?.page, 3)
  assert.equal(fromWide?.width, 1600)
  assert.equal(fromWide?.height, 1000)
  assert.equal(fromWide?.isCover, false)

  const fromWideNoStream = resolveHomeLead({
    featuredPin: undefined,
    artLead: wideArt,
    leadBook: { id: 'b2' } as never,
    canStreamPage: false,
  })
  assert.equal(fromWideNoStream?.src, '/api/v1/books/b2/pages/3/thumbnail')

  const fromSingle = resolveHomeLead({
    featuredPin: undefined,
    artLead: singleArt,
    leadBook: { id: 'b3' } as never,
    canStreamPage: true,
  })
  assert.equal(fromSingle?.src, '/api/v1/books/b3/pages/2/thumbnail')

  const fromCover = resolveHomeLead({
    featuredPin: undefined,
    artLead: null,
    leadBook: book,
    canStreamPage: true,
  })
  assert.equal(fromCover?.sourceType, 'cover')
  assert.equal(fromCover?.src, '/api/v1/books/b1/thumbnail')
  assert.equal(fromCover?.page, undefined)
  assert.equal(fromCover?.isCover, true)
})

test('selectArtPoolItems 跳过已展示的收藏页并限制数量', () => {
  const pool = [
    { bookId: 'b1', seriesId: 's1', page: 2, width: 800, height: 1200, isColor: true, kind: 'page' as const },
    { bookId: 'b2', seriesId: 's2', page: 4, width: 1600, height: 1000, isColor: true, kind: 'wide' as const },
    { bookId: 'b3', seriesId: 's3', page: 2, width: 800, height: 1200, isColor: true, kind: 'page' as const },
    { bookId: 'b4', seriesId: 's4', page: 3, width: 1600, height: 1000, isColor: true, kind: 'wide' as const },
    { bookId: 'b5', seriesId: 's5', page: 2, width: 800, height: 1200, isColor: true, kind: 'page' as const },
  ]
  const shownPins = [{ bookId: 'b1', page: 2 }]
  const picked = selectArtPoolItems(pool, shownPins, 4)
  assert.deepEqual(
    picked.map(item => `${item.bookId}:${item.page}`),
    ['b2:4', 'b3:2', 'b4:3', 'b5:2'],
  )
})

test('artBadgeKey 按彩页与跨页返回角标键', () => {
  assert.equal(artBadgeKey({ kind: 'wide', isColor: true }), 'artWideColor')
  assert.equal(artBadgeKey({ kind: 'page', isColor: true }), 'artColorPage')
  assert.equal(artBadgeKey({ kind: 'wide', isColor: false }), 'artWidePage')
  assert.equal(artBadgeKey({ kind: 'page', isColor: false }), 'artPage')
})
