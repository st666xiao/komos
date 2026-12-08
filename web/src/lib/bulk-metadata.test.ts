import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { Book } from '../api/books.ts'
import type { Series } from '../api/series.ts'
import {
  buildBookBulkPatches,
  buildSeriesBulkPatches,
  createBulkBookDraft,
  createBulkSeriesDraft,
  validateBulkBookDraft,
  validateBulkSeriesDraft,
} from './bulk-metadata.ts'

function makeSeries(id: string, overrides: Partial<Series['metadata']> = {}): Series {
  return {
    id,
    libraryId: 'lib1',
    name: `Series ${id}`,
    created: '2026-01-01T00:00:00Z',
    url: `/series/${id}`,
    booksCount: 1,
    booksReadCount: 0,
    booksUnreadCount: 1,
    booksInProgressCount: 0,
    oneshot: false,
    deleted: false,
    metadata: {
      status: 'ONGOING',
      title: `Title ${id}`,
      titleSort: `Title ${id}`,
      summary: '',
      readingDirection: 'RIGHT_TO_LEFT',
      publisher: '旧出版社',
      ageRating: 13,
      language: 'ja',
      totalBookCount: null,
      genres: ['少年'],
      tags: ['海岸'],
      sharingLabels: ['公开'],
      links: [],
      alternateTitles: [],
      statusLock: false,
      titleLock: false,
      titleSortLock: false,
      summaryLock: false,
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
      ...overrides,
    },
    booksMetadata: { authors: [], tags: [], releaseDate: null, summary: '' },
  }
}

function makeBook(id: string, overrides: Partial<Book['metadata']> = {}): Book {
  return {
    id,
    libraryId: 'lib1',
    seriesId: 's1',
    name: `book-${id}.cbz`,
    seriesTitle: 'Series 1',
    url: `/data/Series 1/book-${id}.cbz`,
    created: '2026-01-01T00:00:00Z',
    number: Number(id.replace(/\D/g, '') || 1),
    sizeBytes: 1024,
    size: '1 KiB',
    fileLastModified: '2026-01-01T00:00:00Z',
    oneshot: false,
    deleted: false,
    metadata: {
      title: `单本 ${id}`,
      summary: '',
      number: '1',
      numberSort: 1,
      releaseDate: '2025-01-01',
      isbn: '',
      authors: [{ name: '原作者', role: 'writer' }],
      tags: ['旧标签'],
      links: [],
      titleLock: false,
      summaryLock: false,
      numberLock: false,
      numberSortLock: false,
      releaseDateLock: false,
      authorsLock: false,
      tagsLock: false,
      isbnLock: false,
      linksLock: false,
      ...overrides,
    },
    readProgress: null,
    media: {
      status: 'READY',
      mediaType: 'application/zip',
      pagesCount: 10,
      mediaProfile: 'DIVINA',
      epubDivinaCompatible: false,
    },
  }
}

test('createBulkSeriesDraft detects mixed values and emits only touched fields with auto-lock', () => {
  const s1 = makeSeries('s1', { status: 'ONGOING', publisher: 'A社', tags: ['海岸', '旅行'], genres: ['恋爱'] })
  const s2 = makeSeries('s2', { status: 'ENDED', publisher: 'A社', tags: ['校园'], genres: ['日常'] })
  const draft = createBulkSeriesDraft([s1, s2])

  assert.equal(draft.mixed.status, true)
  assert.equal(draft.status, '')
  assert.equal(draft.mixed.publisher, false)
  assert.equal(draft.publisher, 'A社')

  draft.status = 'ENDED'
  draft.statusTouched = true
  draft.statusLock = true
  draft.tags = ['精选']
  draft.tagsMode = 'append'
  draft.tagsTouched = true
  draft.tagsLock = true

  assert.deepEqual(validateBulkSeriesDraft(draft), {})
  const patches = buildSeriesBulkPatches([s1, s2], draft)
  assert.equal(patches.length, 2)

  assert.deepEqual(patches[0].patch, {
    status: 'ENDED',
    statusLock: true,
    tags: ['海岸', '旅行', '精选'],
    tagsLock: true,
  })
  assert.deepEqual(patches[1].patch, {
    status: 'ENDED',
    statusLock: true,
    tags: ['校园', '精选'],
    tagsLock: true,
  })
  // Untouched fields must not leak into patch
  assert.equal('publisher' in patches[0].patch, false)
  assert.equal('genres' in patches[0].patch, false)
})

test('validateBulkSeriesDraft checks ageRating and BCP-47 language', () => {
  const draft = createBulkSeriesDraft([makeSeries('s1')])
  draft.ageRating = 'abc'
  draft.ageRatingTouched = true
  draft.language = 'invalid_lang_123'
  draft.languageTouched = true
  const errors = validateBulkSeriesDraft(draft)
  assert.ok(errors.ageRating)
  assert.ok(errors.language)
})

test('buildBookBulkPatches supports append/replace tags & authors and per-book basic edits', () => {
  const b1 = makeBook('b1', { tags: ['旧标签'], authors: [{ name: '原作者', role: 'writer' }] })
  const b2 = makeBook('b2', { tags: ['另一标签'], authors: [{ name: '画师B', role: 'penciller' }] })
  const draft = createBulkBookDraft([b1, b2])

  draft.tags = ['新标签']
  draft.tagsMode = 'append'
  draft.tagsTouched = true
  draft.tagsLock = true

  draft.authors = [{ name: '新作者', role: 'writer' }]
  draft.authorsMode = 'replace'
  draft.authorsTouched = true
  draft.authorsLock = true

  draft.perBook.b2.releaseDate = '2026-02-30'
  assert.ok(validateBulkBookDraft(draft)['b2.releaseDate'])

  draft.perBook.b2.releaseDate = '2026-03-01'
  draft.perBook.b2.releaseDateLock = true
  draft.perBook.b2.isbn = '9782205043754'
  draft.perBook.b2.isbnLock = true
  assert.deepEqual(validateBulkBookDraft(draft), {})

  const batch = buildBookBulkPatches([b1, b2], draft)
  assert.deepEqual(batch.b1, {
    tags: ['旧标签', '新标签'],
    tagsLock: true,
    authors: [{ name: '新作者', role: 'writer' }],
    authorsLock: true,
  })
  assert.deepEqual(batch.b2, {
    tags: ['另一标签', '新标签'],
    tagsLock: true,
    authors: [{ name: '新作者', role: 'writer' }],
    authorsLock: true,
    releaseDate: '2026-03-01',
    releaseDateLock: true,
    isbn: '9782205043754',
    isbnLock: true,
  })
})
