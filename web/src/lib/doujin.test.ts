import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import {
  applyPreferredTranslators,
  buildDoujinQueryString,
  createEmptyDoujinFilters,
  doujinFilterCount,
  filenameTags,
  newTags,
  normalizeBlockedTagInput,
  parseDoujinUrlQuery,
  parseTankoubonToc,
  serializeDoujinUrlQuery,
  toggleDoujinTriState,
} from './doujin.ts'
import type { DoujinBookCard } from '../api/doujin.ts'

describe('doujin filename tags', () => {
  it('suggests unique non-empty parsed values and excludes existing tags', () => {
    const parsed = {
      authors: [' 青空ミナト ', '青空ミナト', '  '], circles: ['某某工房'], parodies: [],
      event: 'C100', language: null, translators: ['Example', 'example'], flags: [],
    }
    assert.deepEqual(filenameTags(parsed, ['EVENT:c100', '既有标签']), [
      'artist:青空ミナト', 'group:某某工房', 'translator:Example',
    ])
  })

  it('excludes tags already added since the preview', () => {
    assert.deepEqual(newTags(['group:某某工房', 'translator:Example'], ['translator:example']), ['group:某某工房'])
  })
})

describe('doujin filters and query sync', () => {
  it('cycles tri-state picks: none -> include -> exclude -> none', () => {
    let state = createEmptyDoujinFilters()
    state = toggleDoujinTriState(state, 'parody', 'genshin impact')
    assert.deepEqual(state.parody, ['genshin impact'])
    assert.deepEqual(state.excludeParody, [])

    state = toggleDoujinTriState(state, 'parody', 'genshin impact')
    assert.deepEqual(state.parody, [])
    assert.deepEqual(state.excludeParody, ['genshin impact'])

    state = toggleDoujinTriState(state, 'parody', 'genshin impact')
    assert.deepEqual(state.parody, [])
    assert.deepEqual(state.excludeParody, [])
  })

  it('builds canonical query string and round-trips through URL query params', () => {
    const state = {
      ...createEmptyDoujinFilters(),
      parody: ['原神'],
      language: ['chinese'],
      excludeTag: ['other:ai generated'],
      eventFrom: 'comiket:000103',
      eventTo: 'comiket:000105',
      minPages: 20,
      readStatus: 'UNREAD' as const,
    }
    const queryStr = buildDoujinQueryString(state)
    assert.match(queryStr, /parody:原神/)
    assert.match(queryStr, /language:chinese/)
    assert.match(queryStr, /-other:"ai generated"/)
    assert.match(queryStr, /pages:20\.\./)
    assert.match(queryStr, /read:unread/)
    assert.equal(doujinFilterCount(state), 6)

    const urlQuery = serializeDoujinUrlQuery(state, 'event,desc', 'circle', true)
    const parsed = parseDoujinUrlQuery(urlQuery)
    assert.deepEqual(parsed.filters.parody, ['原神'])
    assert.deepEqual(parsed.filters.language, ['chinese'])
    assert.deepEqual(parsed.filters.excludeTag, ['other:ai generated'])
    assert.equal(parsed.filters.eventFrom, 'comiket:000103')
    assert.equal(parsed.filters.eventTo, 'comiket:000105')
    assert.equal(parsed.filters.minPages, 20)
    assert.equal(parsed.filters.readStatus, 'UNREAD')
    assert.equal(parsed.sort, 'event,desc')
    assert.equal(parsed.groupBy, 'circle')
    assert.equal(parsed.ignoreBlocked, true)
  })
})

describe('blocked tag input normalization', () => {
  it('parses namespace:value, Chinese namespace aliases, and plain text', () => {
    assert.deepEqual(normalizeBlockedTagInput('other:ai generated'), {
      namespace: 'other',
      value: 'ai generated',
    })
    assert.deepEqual(normalizeBlockedTagInput('女性:泳装'), {
      namespace: 'female',
      value: '泳装',
    })
    assert.deepEqual(normalizeBlockedTagInput('AI 生成'), {
      namespace: 'other',
      value: 'ai 生成',
    })
    assert.equal(normalizeBlockedTagInput('   '), null)
  })
})

describe('preferred translators ordering', () => {
  const mkBook = (id: string, title: string, translators: string[]): DoujinBookCard => ({
    id,
    seriesId: 's-' + id,
    libraryId: 'lib-1',
    title,
    originalFilename: `(C104) [某某工房 (青空)] ${title}.cbz`,
    event: 'C104',
    eventKey: 'comiket:000104',
    eventKind: 'comiket',
    eventLabel: 'C104（2024 夏）',
    circles: ['某某工房'],
    authors: ['青空'],
    parodies: [{ value: 'genshin impact', nameZh: '原神' }],
    language: 'chinese',
    languageZh: '中文',
    translators,
    flags: [],
    pageCount: 28,
    readStatus: 'UNREAD',
    releaseDate: null,
    rating: null,
    createdAt: '2026-11-01T00:00:00Z',
    isTankoubon: false,
  })

  it('prioritizes preferred translator version when multiple versions of the same work exist', () => {
    const books = [
      mkBook('b1', '(C104) [某某工房 (青空)] 夏の終わりの約束 [甲汉化组] [DL版]', ['甲汉化组']),
      mkBook('b2', '(C104) [某某工房 (青空)] 夏の終わりの約束 [乙汉化组] [DL版]', ['乙汉化组']),
      mkBook('b3', '別の本', ['甲汉化组']),
    ]
    const result = applyPreferredTranslators(books, ['乙汉化组'])
    assert.equal(result[0].book.id, 'b2')
    assert.equal(result[0].preferredMatch, true)
    assert.equal(result[0].otherVersionCount, 1)
    assert.equal(result[1].book.id, 'b3')
    assert.equal(result.length, 2)
  })

  it('keeps all books untouched when no preferred translator is configured', () => {
    const books = [
      mkBook('b1', '夏の終わりの約束', ['甲汉化组']),
      mkBook('b2', '夏の終わりの約束', ['乙汉化组']),
    ]
    const result = applyPreferredTranslators(books, [])
    assert.equal(result.length, 2)
    assert.equal(result[0].preferredMatch, false)
  })
})

describe('tankoubon TOC parser', () => {
  it('extracts numbered or page-marked chapters from summary text', () => {
    const summary = [
      '收录篇目：',
      '1. 放課後の約束 (COMIC 快楽天 2023.04) p.3',
      '2. 雨宿りの午後 (COMIC 快楽天 2023.07) p.27',
      '3. 描き下ろし p.183',
    ].join('\n')
    const toc = parseTankoubonToc(summary)
    assert.equal(toc.length, 3)
    assert.deepEqual(toc[0], { title: '放課後の約束', magazine: 'COMIC 快楽天 2023.04', page: 'p.3' })
    assert.deepEqual(toc[2], { title: '描き下ろし', magazine: '', page: 'p.183' })
  })

  it('returns empty array for plain descriptions without chapter entries', () => {
    assert.deepEqual(parseTankoubonToc('这是一本普通的同人志简介，没有目录。'), [])
    assert.deepEqual(parseTankoubonToc(null), [])
  })
})
