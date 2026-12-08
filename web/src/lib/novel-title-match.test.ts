import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  cleanBookField,
  isExactSearchTitleMatch,
  matchTitle,
  normalizeTitle,
} from './novel-title-match.ts'

interface FixtureCases {
  cleanCases: Array<{ input: string; expected: string }>
  normalizeCases: Array<{
    input: string
    normalized: string
    baseNormalized: string
    strippedTrailingBracket: boolean
  }>
  matchCases: Array<{
    target: string
    candidate: string
    expected: 'exact' | 'loose' | null
  }>
}

const here = dirname(fileURLToPath(import.meta.url))
const fixturePath = resolve(here, '../../../crates/server/tests/fixtures/novel-title-match-cases.json')
const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as FixtureCases

test('shared JSON fixture cases match frontend rules identically', () => {
  for (const c of fixture.cleanCases) {
    assert.equal(cleanBookField(c.input), c.expected, `cleanBookField(${JSON.stringify(c.input)})`)
  }

  for (const c of fixture.normalizeCases) {
    const got = normalizeTitle(c.input)
    assert.equal(got.normalized, c.normalized, `normalized for ${JSON.stringify(c.input)}`)
    assert.equal(got.baseNormalized, c.baseNormalized, `baseNormalized for ${JSON.stringify(c.input)}`)
    assert.equal(
      got.strippedTrailingBracket,
      c.strippedTrailingBracket,
      `strippedTrailingBracket for ${JSON.stringify(c.input)}`,
    )
  }

  for (const c of fixture.matchCases) {
    const got = matchTitle(c.target, c.candidate)
    assert.equal(got, c.expected, `matchTitle(${JSON.stringify(c.target)}, ${JSON.stringify(c.candidate)})`)
    assert.equal(
      isExactSearchTitleMatch(c.target, c.candidate),
      c.expected !== null,
      `isExactSearchTitleMatch(${JSON.stringify(c.target)}, ${JSON.stringify(c.candidate)})`,
    )
  }
})
