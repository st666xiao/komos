import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  encodeLibraryPrefs, landingRoute, moveItem, orderLibraries, parseLandingPrefs, parseLibraryPrefs, pinnedLibraries,
} from './library-prefs.ts'

const libs = [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }]

test('解析上游 webui.libraries，坏值当作没设', () => {
  assert.deepEqual(parseLibraryPrefs(undefined), {})
  assert.deepEqual(parseLibraryPrefs('not json'), {})
  assert.deepEqual(parseLibraryPrefs('[1]'), {})
  assert.deepEqual(parseLibraryPrefs('{"a":{"order":2,"unpinned":true,"x":1},"b":{"order":"1"},"c":3}'),
    { a: { order: 2, unpinned: true }, b: {} })
})

test('有 order 的在前，其余保持服务器顺序；固定过滤掉 unpinned', () => {
  const prefs = parseLibraryPrefs('{"c":{"order":0},"a":{"order":1,"unpinned":true}}')
  assert.deepEqual(orderLibraries(libs, prefs).map(l => l.id), ['c', 'a', 'b', 'd'])
  assert.deepEqual(pinnedLibraries(libs, prefs).map(l => l.id), ['c', 'b', 'd'])
  assert.deepEqual(pinnedLibraries(libs, {}).map(l => l.id), ['a', 'b', 'c', 'd'])
})

test('按当前顺序写回 order 与 unpinned', () => {
  assert.deepEqual(encodeLibraryPrefs(['b', 'a'], new Set(['a'])), { b: { order: 0 }, a: { order: 1, unpinned: true } })
})

test('移动一项并夹在范围内', () => {
  assert.deepEqual(moveItem(['a', 'b', 'c'], 0, 2), ['b', 'c', 'a'])
  assert.deepEqual(moveItem(['a', 'b', 'c'], 2, -5), ['c', 'a', 'b'])
  assert.deepEqual(moveItem(['a', 'b', 'c'], 9, 0), ['a', 'b', 'c'])
})

test('先看哪一页：只认书墙和单本', () => {
  assert.deepEqual(parseLandingPrefs('{"a":"books","b":"wall","c":"recommended"}'), { a: 'books', b: 'wall' })
  assert.equal(landingRoute('a', 'books').name, 'library-books')
  assert.equal(landingRoute('a', undefined).name, 'library')
})
