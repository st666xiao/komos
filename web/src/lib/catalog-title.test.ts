import assert from 'node:assert/strict'
import { test } from 'node:test'
import { cleanTitle, parseTitleInfo, titleParts } from './title.ts'
import { aiContentCondition, isAiContentBook } from './ai-content.ts'

test('清洗嵌套括号，保留正标题并识别常用译名', () => {
  assert.equal(cleanTitle('(C100) [社团 (作者)] 星の記憶 [汉化组]'), '星の記憶')
  assert.deepEqual(titleParts('[Author] Dream'), { original: 'Dream', translation: '梦' })
  assert.deepEqual(parseTitleInfo('(C100) [Circle (Artist)] Story (Series) [CN]'), {
    event: 'C100', group: 'Circle', artist: 'Artist', title: 'Story', series: 'Series', language: 'CN',
  })
})

test('AI 识别检查文件名、元数据标题和精确标签', () => {
  const book = (name: string, title: string, tags: string[] = []) => ({ name, metadata: { title, tags } })
  assert.equal(isAiContentBook(book('Story [AI-generated]', '故事')), true)
  assert.equal(isAiContentBook(book('Story', '故事（AI绘画）')), true)
  assert.equal(isAiContentBook(book('Story', '故事', ['AI生成'])), true)
  assert.equal(isAiContentBook(book('Story [AI汉化]', 'AI 译者', ['AI生成讨论'])), false)
  assert.equal(aiContentCondition({ i: 'a' }), null)
  const include = aiContentCondition({ i: 'i' })?.anyOf
  const exclude = aiContentCondition({ i: 'e' })?.allOf
  assert.equal(include?.length, 18)
  assert.equal(exclude?.length, 18)
  assert.deepEqual(include?.at(-1), { tag: { operator: 'is', value: 'AI Generated' } })
  assert.deepEqual(exclude?.at(-1), { tag: { operator: 'isNot', value: 'AI Generated' } })
})
