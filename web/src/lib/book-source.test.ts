import assert from 'node:assert/strict'
import { it } from 'node:test'
import { bookSourcePath } from './book-source.ts'

it('preserves search and rank queries for the return link', () => {
  for (const source of ['/search?q=%E6%BC%AB%E7%94%BB&library=a&library=b&p=2', '/rank?by=eh&order=asc&read=unread']) {
    assert.equal(bookSourcePath(source), source)
  }
})

it('ignores other paths, external URLs and repeated source parameters', () => {
  for (const source of [null, ['/rank', '/search'], '/admin', '/rank/other', '//example.test/rank', 'https://example.test/search']) {
    assert.equal(bookSourcePath(source), undefined)
  }
})
