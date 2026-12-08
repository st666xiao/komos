import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  AUTHOR_ROLES,
  READING_DIRECTIONS,
  SERIES_STATUSES,
  createBookDraft,
  createSeriesDraft,
  getBookChanges,
  getSeriesChanges,
  validateBookDraft,
  validateSeriesDraft,
} from './metadata-editor.ts'

function sampleSeriesMetadata() {
  return {
    status: 'ONGOING',
    title: '海风来信',
    titleSort: '海风来信',
    summary: '原简介',
    readingDirection: 'RIGHT_TO_LEFT',
    publisher: '海边社',
    ageRating: 13 as number | null,
    language: 'zh-Hans',
    totalBookCount: 3 as number | null,
    genres: ['恋爱'],
    tags: ['海岸', '旅行'],
    sharingLabels: ['公开'],
    links: [{ label: '官网', url: 'https://example.test/series' }],
    alternateTitles: [{ label: 'en', title: 'Sea Breeze Letters' }],
    statusLock: false,
    titleLock: false,
    titleSortLock: false,
    summaryLock: true,
    readingDirectionLock: false,
    publisherLock: false,
    ageRatingLock: false,
    languageLock: false,
    totalBookCountLock: false,
    genresLock: false,
    tagsLock: false,
    sharingLabelsLock: false,
    linksLock: false,
    alternateTitlesLock: false,
  }
}

function sampleBookMetadata() {
  return {
    title: '潮汐手札',
    summary: '第二卷',
    number: '2',
    numberSort: 2,
    releaseDate: '2024-05-01' as string | null,
    isbn: '9782205043754',
    authors: [{ name: '合成作者', role: 'writer' }],
    tags: ['海岸'],
    links: [{ label: '介绍', url: 'https://example.test/book' }],
    titleLock: false,
    summaryLock: false,
    numberLock: false,
    numberSortLock: false,
    releaseDateLock: false,
    authorsLock: false,
    tagsLock: false,
    isbnLock: false,
    linksLock: false,
  }
}

test('constants expose Komga enums and all 8 author roles', () => {
  assert.deepEqual(SERIES_STATUSES, ['ENDED', 'ONGOING', 'ABANDONED', 'HIATUS'])
  assert.deepEqual(READING_DIRECTIONS, ['LEFT_TO_RIGHT', 'RIGHT_TO_LEFT', 'VERTICAL', 'WEBTOON'])
  assert.deepEqual(AUTHOR_ROLES, [
    'writer',
    'penciller',
    'inker',
    'colorist',
    'letterer',
    'cover',
    'editor',
    'translator',
  ])
})

test('validateSeriesDraft catches invalid fields and accepts valid ones', () => {
  const base = createSeriesDraft(sampleSeriesMetadata())
  assert.deepEqual(validateSeriesDraft(base), {})

  const invalid = createSeriesDraft(sampleSeriesMetadata())
  invalid.title = '   '
  invalid.titleSort = ''
  invalid.ageRating = 'abc'
  invalid.totalBookCount = 'abc'
  invalid.language = '123'
  invalid.alternateTitles = [{ label: '', title: 'Alt' }]
  invalid.links = [
    { label: 'FTP', url: 'ftp://a.test' },
    { label: 'JS', url: 'javascript:alert(1)' },
    { label: 'Bad', url: 'not-a-url' },
    { label: '', url: 'https://ok.test' },
  ]
  const errors = validateSeriesDraft(invalid)
  assert.ok(errors.title)
  assert.ok(errors.titleSort)
  assert.ok(errors.ageRating)
  assert.ok(errors.totalBookCount)
  assert.ok(errors.language)
  assert.ok(errors['alternateTitles.0'])
  assert.ok(errors['links.0'])
  assert.ok(errors['links.1'])
  assert.ok(errors['links.2'])
  assert.ok(errors['links.3'])

  const neg = createSeriesDraft(sampleSeriesMetadata())
  neg.ageRating = '-1'
  neg.totalBookCount = '0'
  const negErrors = validateSeriesDraft(neg)
  assert.ok(negErrors.ageRating)
  assert.ok(negErrors.totalBookCount)

  const decimalAge = createSeriesDraft(sampleSeriesMetadata())
  decimalAge.ageRating = '1.5'
  assert.ok(validateSeriesDraft(decimalAge).ageRating)

  const valid = createSeriesDraft(sampleSeriesMetadata())
  valid.language = 'ja'
  valid.ageRating = ''
  valid.totalBookCount = ''
  valid.links = [
    { label: 'HTTP', url: 'http://a.test' },
    { label: 'HTTPS', url: 'https://b.test/path?q=1' },
  ]
  assert.deepEqual(validateSeriesDraft(valid), {})
})

test('validateBookDraft catches invalid fields and accepts valid ones', () => {
  const base = createBookDraft(sampleBookMetadata())
  assert.deepEqual(validateBookDraft(base), {})

  const invalid = createBookDraft(sampleBookMetadata())
  invalid.title = ' '
  invalid.number = ''
  invalid.numberSort = 'xyz'
  invalid.releaseDate = '2024-02-30'
  invalid.isbn = '123456'
  invalid.authors = [{ name: '  ', role: 'penciller' }]
  invalid.links = [{ label: 'Bad', url: 'ftp://example.com' }]
  const errors = validateBookDraft(invalid)
  assert.ok(errors.title)
  assert.ok(errors.number)
  assert.ok(errors.numberSort)
  assert.ok(errors.releaseDate)
  assert.ok(errors.isbn)
  assert.ok(errors['authors.0'])
  assert.ok(errors['links.0'])

  const badFormatDate = createBookDraft(sampleBookMetadata())
  badFormatDate.releaseDate = '2024/01/01'
  assert.ok(validateBookDraft(badFormatDate).releaseDate)

  const badCheckIsbn = createBookDraft(sampleBookMetadata())
  badCheckIsbn.isbn = '9780306406158'
  assert.ok(validateBookDraft(badCheckIsbn).isbn)

  const valid = createBookDraft(sampleBookMetadata())
  valid.releaseDate = ''
  valid.isbn = '978-0-306-40615-7'
  valid.numberSort = '2.5'
  assert.deepEqual(validateBookDraft(valid), {})
})

test('getSeriesChanges tracks field changes, tab counts, auto-locks, manual unlocks, and clearing nullable fields', () => {
  const initial = createSeriesDraft(sampleSeriesMetadata())
  const draft = createSeriesDraft(sampleSeriesMetadata())

  assert.equal(getSeriesChanges(initial, draft).totalCount, 0)

  draft.title = '海风来信 · 修订'
  draft.titleLock = true
  draft.summaryLock = false // unlock without changing summary text
  draft.ageRating = ''
  draft.ageRatingLock = true
  draft.totalBookCount = ''
  draft.totalBookCountLock = true
  draft.readingDirection = ''
  draft.readingDirectionLock = true

  const res = getSeriesChanges(initial, draft)
  assert.equal(res.tabCounts.basic, 5)
  assert.equal(res.totalCount, 5)
  assert.deepEqual(res.changedFields.has('title'), true)
  assert.deepEqual(res.changedFields.has('summary'), true)
  assert.deepEqual(res.patch, {
    title: '海风来信 · 修订',
    titleLock: true,
    summaryLock: false,
    ageRating: null,
    ageRatingLock: true,
    totalBookCount: null,
    totalBookCountLock: true,
    readingDirection: null,
    readingDirectionLock: true,
  })
})

test('getBookChanges tracks field changes, authors normalization, releaseDate null, and locks', () => {
  const initial = createBookDraft(sampleBookMetadata())
  const draft = createBookDraft(sampleBookMetadata())

  draft.number = '2.5'
  draft.numberLock = true
  draft.releaseDate = ''
  draft.releaseDateLock = true
  draft.authors = [{ name: ' 新画师 ', role: 'penciller' }]
  draft.authorsLock = true

  const res = getBookChanges(initial, draft)
  assert.equal(res.tabCounts.basic, 2)
  assert.equal(res.tabCounts.authors, 1)
  assert.equal(res.totalCount, 3)
  assert.deepEqual(res.patch, {
    number: '2.5',
    numberLock: true,
    releaseDate: null,
    releaseDateLock: true,
    authors: [{ name: '新画师', role: 'penciller' }],
    authorsLock: true,
  })
})
