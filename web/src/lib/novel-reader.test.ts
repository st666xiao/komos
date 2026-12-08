import assert from 'node:assert/strict'
import test from 'node:test'
import type { NovelPurifyRule, NovelTocItem } from '../api/novel.ts'
import {
  computeRulerCacheMetrics,
  estimateReadingMinutes,
  filterApplicablePurifyRules,
  resolveNovelFontStack,
  resolveNovelThemeColors,
  splitParagraphs,
} from './novel-reader.ts'

test('splitParagraphs normalizes whitespace and computes contiguous offsets', () => {
  const paras = splitParagraphs('\r\n　　第一段话。\n\n   第二段话。  \r\n')
  assert.equal(paras.length, 2)
  assert.equal(paras[0].text, '第一段话。')
  assert.equal(paras[0].startOffset, 0)
  assert.equal(paras[0].endOffset, 5)
  assert.equal(paras[1].text, '第二段话。')
  assert.equal(paras[1].startOffset, 5)
  assert.equal(paras[1].endOffset, 10)
})

test('estimateReadingMinutes returns at least 1 minute and scales by character count', () => {
  assert.equal(estimateReadingMinutes('短文本'), 1)
  assert.equal(estimateReadingMinutes('字'.repeat(1800), 450), 4)
})

test('computeRulerCacheMetrics computes cursor, cached bar, and consecutive ahead count', () => {
  const toc: NovelTocItem[] = [
    { index: 0, title: '第一卷', volumeName: '第一卷', isVolume: true, isVip: false, isPay: false, isCached: false, readState: 'read' },
    { index: 1, title: '第 1 章', volumeName: '第一卷', isVolume: false, isVip: false, isPay: false, isCached: true, readState: 'read' },
    { index: 2, title: '第 2 章', volumeName: '第一卷', isVolume: false, isVip: false, isPay: false, isCached: true, readState: 'current' },
    { index: 3, title: '第 3 章', volumeName: '第一卷', isVolume: false, isVip: false, isPay: false, isCached: true, readState: 'unread' },
    { index: 4, title: '第 4 章', volumeName: '第一卷', isVolume: false, isVip: false, isPay: false, isCached: true, readState: 'unread' },
    { index: 5, title: '第 5 章', volumeName: '第一卷', isVolume: false, isVip: false, isPay: false, isCached: false, readState: 'unread' },
  ]
  const metrics = computeRulerCacheMetrics(toc, 2)
  assert.equal(metrics.total, 5)
  assert.equal(metrics.currentPos, 1)
  assert.equal(metrics.bookPercent, 40)
  assert.equal(metrics.cursorPercent, 25)
  assert.equal(metrics.cachedCount, 4)
  assert.equal(metrics.cachedBarPercent, 80)
  assert.equal(metrics.cachedAheadCount, 2)
})

test('filterApplicablePurifyRules keeps global, matching source, and matching book sorted by tier', () => {
  const mk = (overrides: Partial<NovelPurifyRule>): NovelPurifyRule => ({
    id: 'r',
    name: 'rule',
    pattern: 'x',
    replacement: '',
    isRegex: false,
    scopeType: 'global',
    scopeTarget: '',
    enabled: true,
    sortOrder: 0,
    originSourceUrl: null,
    createdAt: '2026-11-28T00:00:00Z',
    updatedAt: '2026-11-28T00:00:00Z',
    ...overrides,
  })
  const all = [
    mk({ id: 'b1', scopeType: 'book', scopeTarget: 'book-1' }),
    mk({ id: 'b2', scopeType: 'book', scopeTarget: 'book-2' }),
    mk({ id: 's1', scopeType: 'source', scopeTarget: 'src-1', originSourceUrl: 'https://a.test' }),
    mk({ id: 's2', scopeType: 'source', scopeTarget: 'src-2', originSourceUrl: 'https://b.test' }),
    mk({ id: 'g1', scopeType: 'global' }),
  ]
  const filtered = filterApplicablePurifyRules(all, 'book-1', 'src-1', 'https://a.test')
  assert.deepEqual(filtered.map(r => r.id), ['g1', 's1', 'b1'])
})

test('resolveNovelThemeColors and resolveNovelFontStack align with EPUB reader', () => {
  assert.deepEqual(resolveNovelThemeColors('auto', 'paper'), {
    activeTheme: 'paper',
    backgroundColor: '#f2ecdd',
    textColor: '#1c1c1c',
  })
  assert.deepEqual(resolveNovelThemeColors('sepia', 'ink'), {
    activeTheme: 'sepia',
    backgroundColor: '#e8dbbc',
    textColor: '#3b2f1e',
  })
  assert.ok(resolveNovelFontStack('serif').includes('Songti SC'))
  assert.ok(resolveNovelFontStack('sans').includes('PingFang SC'))
  assert.equal(resolveNovelFontStack('LXGW WenKai'), 'LXGW WenKai')
})
