import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  buildTocSegments,
  classifyPreviewIssues,
  computeShelfProgress,
  findSegmentForChapter,
  highlightKeyword,
  isCoverImageValid,
  parseChapterCountHint,
  parseExploreKindDisplay,
  sourceStatusInfo,
  titleHue,
} from './novel.ts'

test('titleHue returns deterministic hue within 0..359', () => {
  const h1 = titleHue('蛊真人')
  const h2 = titleHue('蛊真人')
  const h3 = titleHue('长夜行舟')
  assert.equal(h1, h2)
  assert.ok(Number.isInteger(h1) && h1 >= 0 && h1 < 360)
  assert.ok(Number.isInteger(h3) && h3 >= 0 && h3 < 360)
  assert.notEqual(h1, h3)
  assert.equal(titleHue(''), 0)
})

test('isCoverImageValid rejects missing or small cover images', () => {
  assert.equal(isCoverImageValid(0, 0), false)
  assert.equal(isCoverImageValid(60, 80), false)
  assert.equal(isCoverImageValid(119, 200), false)
  assert.equal(isCoverImageValid(120, 159), false)
  assert.equal(isCoverImageValid(120, 160), true)
  assert.equal(isCoverImageValid(300, 400), true)
})

test('sourceStatusInfo derives status tone, label, and attention flag', () => {
  assert.deepEqual(
    sourceStatusInfo({
      enabled: false,
      needsLogin: true,
      loggedIn: false,
      needsBrowser: false,
      missingJavaApis: [],
      lastTestStatus: 'failed',
    }),
    { tone: 'off', label: '停用', needsAttention: false },
  )
  assert.deepEqual(
    sourceStatusInfo({
      enabled: true,
      needsLogin: true,
      loggedIn: false,
      needsBrowser: false,
      missingJavaApis: [],
      lastTestStatus: null,
    }),
    { tone: 'warn', label: '要登录', needsAttention: true },
  )
  assert.deepEqual(
    sourceStatusInfo({
      enabled: true,
      needsLogin: false,
      loggedIn: false,
      needsBrowser: false,
      missingJavaApis: [],
      lastTestStatus: 'failed',
    }),
    { tone: 'bad', label: '不能用', needsAttention: true },
  )
  assert.deepEqual(
    sourceStatusInfo({
      enabled: true,
      needsLogin: false,
      loggedIn: false,
      needsBrowser: false,
      missingJavaApis: ['java.queryTTF'],
      lastTestStatus: 'ok',
    }),
    { tone: 'warn', label: '有问题', needsAttention: true },
  )
  assert.deepEqual(
    sourceStatusInfo({
      enabled: true,
      needsLogin: true,
      loggedIn: true,
      needsBrowser: false,
      missingJavaApis: [],
      lastTestStatus: 'ok',
    }),
    { tone: 'ok', label: '能用', needsAttention: false },
  )
  assert.deepEqual(
    sourceStatusInfo({
      enabled: true,
      needsLogin: false,
      loggedIn: false,
      needsBrowser: false,
      missingJavaApis: [],
      lastTestStatus: null,
    }),
    { tone: 'ok', label: '未测试', needsAttention: false },
  )
})

test('classifyPreviewIssues buckets preview items by reason', () => {
  const grouped = classifyPreviewIssues([
    {
      index: 0,
      sourceUrl: 'https://a.example.com',
      name: '登录源',
      group: null,
      lastUpdateTime: 0,
      category: 'limited',
      duplicate: false,
      existingUpdatedAt: null,
      needsJs: true,
      needsLogin: true,
      needsBrowser: false,
      missingJavaApis: [],
      ruleCompileFailures: [],
      importError: null,
    },
    {
      index: 1,
      sourceUrl: 'https://b.example.com',
      name: '浏览器源',
      group: null,
      lastUpdateTime: 0,
      category: 'limited',
      duplicate: true,
      existingUpdatedAt: 100,
      needsJs: true,
      needsLogin: false,
      needsBrowser: true,
      missingJavaApis: ['java.queryTTF'],
      ruleCompileFailures: [],
      importError: null,
    },
    {
      index: 2,
      sourceUrl: null,
      name: '坏源',
      group: null,
      lastUpdateTime: 0,
      category: 'invalid',
      duplicate: false,
      existingUpdatedAt: null,
      needsJs: false,
      needsLogin: false,
      needsBrowser: false,
      missingJavaApis: [],
      ruleCompileFailures: [],
      importError: '缺少 bookSourceUrl',
    },
  ])
  assert.equal(grouped.needLogin.length, 1)
  assert.equal(grouped.needBrowser.length, 1)
  assert.equal(grouped.missingApis.length, 1)
  assert.equal(grouped.invalid.length, 1)
  assert.equal(grouped.duplicates.length, 1)
})

test('buildTocSegments handles 2400 chapters in asc/desc and locates current segment', () => {
  const items = Array.from({ length: 2400 }, (_, index) => ({
    index,
    title: index % 600 === 0 ? `第${index / 600 + 1}卷` : `第 ${index} 章`,
    volumeName: `第${Math.floor(index / 600) + 1}卷`,
    isVolume: index % 600 === 0,
    isVip: false,
    isPay: false,
    isCached: index >= 612 && index <= 617,
    readState: (index < 612 ? 'read' : index === 612 ? 'current' : 'unread') as 'read' | 'current' | 'unread',
  }))
  const asc = buildTocSegments(items, 'asc', 150)
  assert.equal(asc.length, 16)
  assert.equal(findSegmentForChapter(asc, 612), 4)
  const desc = buildTocSegments(items, 'desc', 150)
  assert.equal(desc[0].items[0].index, 2399)
  assert.equal(findSegmentForChapter(desc, 612), 11)
})

test('highlightKeyword splits matches case-insensitively without HTML injection', () => {
  assert.deepEqual(highlightKeyword('《蛊真人》同人<script>', '蛊真人'), [
    { text: '《', match: false },
    { text: '蛊真人', match: true },
    { text: '》同人<script>', match: false },
  ])
  assert.deepEqual(highlightKeyword('Hello World', 'world'), [
    { text: 'Hello ', match: false },
    { text: 'World', match: true },
  ])
})

test('parseExploreKindDisplay normalizes Legado interactive controls', () => {
  assert.deepEqual(
    parseExploreKindDisplay({
      title: '排序',
      type: 'select',
      chars: ['人气', null, ' 最新 '],
      default: '人气',
      viewName: "'排序方式'",
    }),
    {
      kindType: 'select',
      label: '排序方式',
      options: ['人气', '最新'],
      defaultValue: '人气',
    },
  )
  assert.deepEqual(
    parseExploreKindDisplay({ title: '玄幻', url: '/xuanhuan' }),
    {
      kindType: 'url',
      label: '玄幻',
      options: [],
      defaultValue: '',
    },
  )
})

test('computeShelfProgress and parseChapterCountHint compute numbers accurately', () => {
  assert.equal(computeShelfProgress(0, 100), 1)
  assert.equal(computeShelfProgress(611, 2334), 26)
  assert.equal(computeShelfProgress(99, 100), 100)
  assert.equal(computeShelfProgress(0, 0), 0)
  assert.equal(parseChapterCountHint('第 2290 章 大结局'), 2290)
  assert.equal(parseChapterCountHint('第120章'), 120)
  assert.equal(parseChapterCountHint('2334'), 2334)
  assert.equal(parseChapterCountHint('番外'), null)
})
