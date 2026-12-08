import assert from 'node:assert/strict'
import test from 'node:test'
import { classifySourceResult, groupSourceChapters, markNewPermissions, type SourceChapter } from './plugins.ts'

test('升级只标记服务端报告新增的权限', () => {
  assert.deepEqual(markNewPermissions(
    ['domain site.test', 'domain *.img.test', 'domain extra.test', 'storage', 'memoryMb'],
    ['domain extra.test', 'memoryMb 32 -> 48'],
  ), [
    { key: 'domain site.test', added: false },
    { key: 'domain *.img.test', added: false },
    { key: 'domain extra.test', added: true },
    { key: 'storage', added: false },
    { key: 'memoryMb', added: true },
  ])
})

test('首次安装列出已声明的权限且不显示新增标记', () => {
  assert.deepEqual(markNewPermissions(['domain site.test', 'secrets'], []), [
    { key: 'domain site.test', added: false },
    { key: 'secrets', added: false },
  ])
})

const chapterA = { id: 'a', title: '第 1 话', group: '卷一', published: 100 }
const chapterB = { id: 'b', title: '第 2 话', group: '卷一', published: 200 }
const chapterC = { id: 'c', title: '番外', group: null, published: null }
const chapterD = { id: 'd', title: '附页', group: null, published: null }
const chapters: readonly SourceChapter[] = Object.freeze([chapterC, chapterA, chapterB, chapterD])

test('章节按卷分组，新的在前，同日期或无日期保持原顺序', () => {
  assert.deepEqual(groupSourceChapters(chapters, 'newest'), [
    { label: '卷一', chapters: [chapterB, chapterA] },
    { label: null, chapters: [chapterC, chapterD] },
  ])
})

test('旧的在前时只调整卷内排序并保留无卷名的章节', () => {
  assert.deepEqual(groupSourceChapters(chapters, 'oldest'), [
    { label: '卷一', chapters: [chapterA, chapterB] },
    { label: null, chapters: [chapterC, chapterD] },
  ])
})

test('将需要登录、站点打不开和插件超时分别分类', () => {
  assert.deepEqual(classifySourceResult({ status: 409, code: 'login-required' }), { kind: 'login-required' })
  assert.deepEqual(classifySourceResult({ status: 502, code: 'network' }), { kind: 'network' })
  assert.deepEqual(classifySourceResult({ status: 504, code: 'timeout' }), { kind: 'timeout' })
})

test('429 使用 Retry-After 秒数，缺失时仍识别为繁忙', () => {
  assert.deepEqual(classifySourceResult({ status: 429, code: 'busy', retryAfter: '3' }), {
    kind: 'busy', retryAfterSeconds: 3,
  })
  assert.deepEqual(classifySourceResult({ status: 429, code: 'busy' }), { kind: 'busy' })
})

test('只有成功且条目数为零才归为没有结果', () => {
  assert.deepEqual(classifySourceResult({ status: 200, itemCount: 0 }), { kind: 'empty' })
  assert.equal(classifySourceResult({ status: 200, itemCount: 2 }), null)
  assert.deepEqual(classifySourceResult({ status: 404, code: 'not-found' }), { kind: 'other' })
})
