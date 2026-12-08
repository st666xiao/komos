import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  buildTocTitleMap,
  atBookEnd,
  chapterPageNumbers,
  clampProgressionForBackend,
  effectiveFlow,
  epubDefaults,
  epubReadingRtl,
  epubSettings,
  isCjkLanguage,
  locatorToPosition,
  normalizeManifestForReadium,
  normalizeResourceHref,
  parseAnnotations,
  positionToLocator,
  removeAnnotation,
  resolveVertical,
  sampleRulerMarkers,
  searchChapterText,
  tocMarkers,
  updateAnnotationNote,
  upsertAnnotation,
  verticalScrollStep,
  type EpubAnnotation,
  type EpubPosition,
  type RawWebPubLink,
} from './epub.ts'

test('翻页方式和页脚显示兼容旧偏好并保留有效选择', () => {
  assert.equal(epubSettings({}).pageTurn, 'tap')
  assert.equal(epubSettings({}).footerDisplay, 'position')
  assert.equal(epubSettings({ pageTurn: 'both', footerDisplay: 'chapter' }).pageTurn, 'both')
  assert.equal(epubSettings({ pageTurn: 'buttons', footerDisplay: 'chapter' }).footerDisplay, 'chapter')
  assert.equal(epubSettings({ pageTurn: 'none', footerDisplay: 'unknown' }).pageTurn, 'tap')
  assert.equal(epubSettings({ pageTurn: 'none', footerDisplay: 'unknown' }).footerDisplay, 'position')
})

test('横排翻页方向优先采用本册 OPF 并兼容旧 manifest', () => {
  assert.equal(epubReadingRtl({ pageProgressionDirection: 'rtl', readingProgression: 'ltr' }, false), true)
  assert.equal(epubReadingRtl({ pageProgressionDirection: 'ltr', readingProgression: 'rtl' }, false), false)
  assert.equal(epubReadingRtl({ readingProgression: 'rtl' }, false), true)
  assert.equal(epubReadingRtl({}, false), false)
  assert.equal(epubReadingRtl({ pageProgressionDirection: 'ltr' }, true), true)
})

test('本章页数按正文滚动范围计算，兼容 RTL 和不足一屏的末页', () => {
  assert.deepEqual(chapterPageNumbers(0, 320, 600), { page: 1, total: 1 })
  assert.deepEqual(chapterPageNumbers(0, 1800, 600), { page: 1, total: 3 })
  assert.deepEqual(chapterPageNumbers(-600, 1800, 600), { page: 2, total: 3 })
  assert.deepEqual(chapterPageNumbers(690, 1290, 600), { page: 3, total: 3 })
  assert.deepEqual(chapterPageNumbers(0, 1201, 600), { page: 1, total: 2 })
})

function legacyCleanHref(href: string): string {
  return href.split('#')[0]
}

function legacyLocatorToPosition(positions: EpubPosition[], href: string, progression = 0): number {
  const clean = legacyCleanHref(href)
  const matches = positions.filter(p => legacyCleanHref(p.href) === clean)
  if (!matches.length) return positions[0]?.locations.position ?? 1
  const clamped = Math.max(0, Math.min(1, Number.isFinite(progression) ? progression : 0))
  let best = matches[0]
  for (const item of matches) {
    if (item.locations.progression <= clamped + 1e-6) {
      best = item
    } else {
      break
    }
  }
  return best.locations.position
}

function legacyClampProgressionForBackend(positions: EpubPosition[], href: string, progression: number): number {
  const clean = legacyCleanHref(href)
  const matches = positions.filter(p => legacyCleanHref(p.href) === clean)
  const raw = Math.max(0, Math.min(1, Number.isFinite(progression) ? progression : 0))
  if (!matches.length) return raw
  const min = matches[0].locations.progression
  const max = matches[matches.length - 1].locations.progression
  return Math.max(min, Math.min(max, raw))
}

function legacyTocMarkers(toc: RawWebPubLink[] | undefined, positions: EpubPosition[]) {
  if (!toc?.length || !positions.length) return []
  const total = positions.length
  const seen = new Set<string>()
  const markers: { title: string; href: string; position: number; ratio: number }[] = []
  for (const entry of toc) {
    if (!entry.href || !entry.title?.trim()) continue
    const clean = legacyCleanHref(entry.href)
    if (seen.has(clean)) continue
    seen.add(clean)
    const first = positions.find(p => legacyCleanHref(p.href) === clean)
    if (!first) continue
    const position = first.locations.position
    markers.push({
      title: entry.title.trim(),
      href: entry.href,
      position,
      ratio: total <= 1 ? 0 : (position - 1) / (total - 1),
    })
  }
  return markers
}

test('epubSettings 校验默认值与滑块边界', () => {
  const def = epubSettings(undefined)
  assert.deepEqual(def, epubDefaults)

  const parsed = epubSettings({
    theme: 'sepia',
    fontFamily: 'OpenDyslexic',
    fontSize: 99,
    lineHeight: 1.2,
    margin: 5,
    columns: 'spread',
    flow: 'scroll',
    vertical: 'on',
    respectPublisherStyles: false,
  })
  assert.equal(parsed.theme, 'sepia')
  assert.equal(parsed.fontFamily, 'OpenDyslexic')
  assert.equal(parsed.fontSize, epubDefaults.fontSize)
  assert.equal(parsed.lineHeight, epubDefaults.lineHeight)
  assert.equal(parsed.margin, epubDefaults.margin)
  assert.equal(parsed.columns, 'spread')
  assert.equal(parsed.flow, 'scroll')
  assert.equal(parsed.vertical, 'on')
  assert.equal(parsed.respectPublisherStyles, false)
})

test('中日文语言判断、竖排默认逻辑与切回横排恢复原分页设置', () => {
  assert.equal(isCjkLanguage('zh-CN'), true)
  assert.equal(isCjkLanguage(['ja']), true)
  assert.equal(isCjkLanguage('ko-KR'), true)
  assert.equal(isCjkLanguage('en-US'), false)
  assert.equal(isCjkLanguage(''), false)

  assert.equal(resolveVertical('auto', true, true), true)
  assert.equal(resolveVertical('auto', true, false), false)
  assert.equal(resolveVertical('on', true, false), true)
  assert.equal(resolveVertical('off', true, true), false)
  assert.equal(resolveVertical('on', false, true), false)

  const vert = effectiveFlow('paginated', 'spread', true)
  assert.equal(vert.scroll, true)
  assert.equal(vert.flow, 'scroll')
  assert.equal(vert.flowDisabled, true)
  assert.equal(vert.columnsDisabled, true)
  assert.equal(vert.columnCount, null)

  const restored = effectiveFlow('paginated', 'spread', false)
  assert.equal(restored.scroll, false)
  assert.equal(restored.flow, 'paginated')
  assert.equal(restored.flowDisabled, false)
  assert.equal(restored.columnsDisabled, false)
  assert.equal(restored.columnCount, 2)

  const horizScroll = effectiveFlow('scroll', 'spread', false)
  assert.equal(horizScroll.scroll, true)
  assert.equal(horizScroll.columnsDisabled, true)
  assert.equal(horizScroll.columnCount, null)
})

test('规范化 WebPub 清单路径以对齐 positions 与 progression 接口', () => {
  const bookId = 'book/1'
  assert.equal(
    normalizeResourceHref('http://127.0.0.1:25620/api/v1/books/book%2F1/resource/OPS/ch1.xhtml#s1', bookId),
    'OPS/ch1.xhtml#s1',
  )
  assert.equal(
    normalizeResourceHref('/api/v1/books/book%2F1/resource/OPS/ch2.xhtml', bookId),
    'OPS/ch2.xhtml',
  )

  const manifest = normalizeManifestForReadium(
    {
      metadata: { title: '灯塔与船票', language: 'zh', readingProgression: 'ltr' },
      links: [{ rel: 'self', href: 'http://127.0.0.1:25620/api/v1/books/book%2F1/manifest', type: 'application/webpub+json' }],
      readingOrder: [{ href: 'http://127.0.0.1:25620/api/v1/books/book%2F1/resource/OPS/ch1.xhtml', type: 'application/xhtml+xml' }],
      resources: [
        { href: 'http://127.0.0.1:25620/api/v1/books/book%2F1/thumbnail', type: 'image/jpeg' },
        { href: 'http://127.0.0.1:25620/api/v1/books/book%2F1/resource/OPS/style.css', type: 'text/css' },
      ],
      toc: [{ title: '第一章', href: 'http://127.0.0.1:25620/api/v1/books/book%2F1/resource/OPS/ch1.xhtml#top' }],
    },
    bookId,
    'http://127.0.0.1:25620',
    'rtl',
  )
  assert.equal(manifest.metadata.readingProgression, 'rtl')
  assert.equal(manifest.links[0].href, 'http://127.0.0.1:25620/api/v1/books/book%2F1/resource/manifest.json')
  assert.equal(manifest.readingOrder[0].href, 'OPS/ch1.xhtml')
  assert.equal(manifest.resources[0].href, '/api/v1/books/book%2F1/thumbnail')
  assert.equal(manifest.resources[1].href, 'OPS/style.css')
  assert.equal(manifest.toc?.[0].href, 'OPS/ch1.xhtml#top')
})

test('Locator 与位置换算及后端 progression 夹紧', () => {
  const positions: EpubPosition[] = [
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 1, progression: 0, totalProgression: 0.25 } },
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 2, progression: 0.5, totalProgression: 0.5 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 3, progression: 0, totalProgression: 0.75 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 4, progression: 0.5, totalProgression: 1 } },
  ]
  assert.equal(locatorToPosition(positions, 'OPS/ch1.xhtml', 0.4), 1)
  assert.equal(locatorToPosition(positions, 'OPS/ch1.xhtml', 0.5), 2)
  assert.equal(locatorToPosition(positions, 'OPS/ch2.xhtml', 0.9), 4)
  assert.equal(positionToLocator(positions, 3)?.href, 'OPS/ch2.xhtml')
  assert.equal(clampProgressionForBackend(positions, 'OPS/ch1.xhtml', 0.95), 0.5)
  assert.equal(clampProgressionForBackend(positions, 'OPS/ch1.xhtml', 0.3), 0.3)

  const markers = tocMarkers(
    [
      { title: '第一章', href: 'OPS/ch1.xhtml' },
      { title: '第二章', href: 'OPS/ch2.xhtml#part', children: [{ title: '子节', href: 'OPS/ch2.xhtml#sub' }] },
    ],
    positions,
  )
  assert.deepEqual(markers, [
    { title: '第一章', href: 'OPS/ch1.xhtml', position: 1, ratio: 0 },
    { title: '第二章', href: 'OPS/ch2.xhtml#part', position: 3, ratio: 2 / 3 },
  ])
})

test('末章屏尾到底即定位到最后 position，其余情形不提前判读完', () => {
  const positions: EpubPosition[] = [
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 1, progression: 0, totalProgression: 1 / 3 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 2, progression: 0, totalProgression: 2 / 3 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 3, progression: 0.5, totalProgression: 1 } },
  ]
  const last = 'OPS/ch2.xhtml'
  // 末章只有一屏：屏首恒为 0
  assert.equal(atBookEnd(positions, last, 0, { start: 0, end: 1 }), true)
  assert.equal(locatorToPosition(positions, last, clampProgressionForBackend(positions, last, 1)), 3)
  // 滚动到底：屏首到不了 1
  assert.equal(atBookEnd(positions, last + '#s', 0.4, { start: 0.4, end: 0.9995 }), true)
  // 没到底、不是末章、旧范围、无范围
  assert.equal(atBookEnd(positions, last, 0, { start: 0, end: 0.6 }), false)
  assert.equal(atBookEnd(positions, 'OPS/ch1.xhtml', 0, { start: 0, end: 1 }), false)
  assert.equal(atBookEnd(positions, last, 0, { start: 0.4, end: 1 }), false)
  assert.equal(atBookEnd(positions, last, 0, undefined), false)
  assert.equal(atBookEnd([], last, 0, { start: 0, end: 1 }), false)
})

test('书签与划线注释支持笔记编辑、删除，条数多也不丢', () => {
  const mk = (i: number): EpubAnnotation => ({
    id: `a${i}`,
    kind: i % 2 === 0 ? 'bookmark' : 'highlight',
    color: 'red',
    quote: i % 2 === 0 ? '' : 'q',
    note: '',
    chapterTitle: '',
    createdAt: new Date(Date.UTC(2026, 10, 25, 10, 0, i)).toISOString(),
    locator: {
      href: 'c1.xhtml',
      type: 'application/xhtml+xml',
      locations: { position: 1, progression: i / 1000 },
    },
  })

  let list: EpubAnnotation[] = []
  for (let i = 0; i < 1200; i++) {
    list = upsertAnnotation(list, mk(i))
  }
  assert.equal(list.length, 1200)
  assert.equal(list[0].id, 'a1199')
  assert.equal(parseAnnotations(list).length, 1200)

  const edited = updateAnnotationNote(list, 'a509', '重要段落')
  assert.equal(edited.find(x => x.id === 'a509')?.note, '重要段落')

  const removed = removeAnnotation(edited, 'a509')
  assert.equal(removed.length, 1199)
  assert.equal(removed.some(x => x.id === 'a509'), false)

  const parsed = parseAnnotations({ invalid: true })
  assert.deepEqual(parsed, [])
  // 旧偏好里的紧凑格式由服务端原样搬进新表，读取时仍要认得。
  const [old] = parseAnnotations([{ id: 'o', k: 'h', quote: 'q', t: 1700000000, locator: { href: 'c1.xhtml', locations: {} } }])
  assert.equal(old.kind, 'highlight')
  assert.equal(old.color, 'red')
  assert.equal(old.createdAt, '2023-11-14T22:13:20.000Z')
})

test('全书搜索匹配上下文，竖排滚屏步进仅在章末或章首切章', () => {
  const hits = searchChapterText(
    '灯塔的值班表上写着旧船票的故事，第二处旧船票在这里。',
    '第三章',
    'OPS/ch3.xhtml',
    'application/xhtml+xml',
    '旧船票',
    [
      { href: 'OPS/ch3.xhtml', type: 'application/xhtml+xml', locations: { position: 11, progression: 0, totalProgression: 0.5 } },
      { href: 'OPS/ch3.xhtml', type: 'application/xhtml+xml', locations: { position: 12, progression: 0.5, totalProgression: 0.6 } },
    ],
  )
  assert.equal(hits.length, 2)
  assert.equal(hits[0].match, '旧船票')
  assert.equal(hits[0].chapterTitle, '第三章')
  assert.ok(hits[0].position >= 11)

  // vertical-rl：scrollLeft 从 0 向负值移动；scrollWidth=1800, clientWidth=600 -> maxScroll=1200
  assert.deepEqual(
    verticalScrollStep({ scrollLeft: 0, scrollWidth: 1800, clientWidth: 600, verticalLR: false }, 1),
    { action: 'scroll', targetLeft: -540 },
  )
  assert.deepEqual(
    verticalScrollStep({ scrollLeft: -1200, scrollWidth: 1800, clientWidth: 600, verticalLR: false }, 1),
    { action: 'chapter', delta: 1 },
  )
  assert.deepEqual(
    verticalScrollStep({ scrollLeft: -600, scrollWidth: 1800, clientWidth: 600, verticalLR: false }, -1),
    { action: 'scroll', targetLeft: -60 },
  )
  assert.deepEqual(
    verticalScrollStep({ scrollLeft: 0, scrollWidth: 1800, clientWidth: 600, verticalLR: false }, -1),
    { action: 'chapter', delta: -1 },
  )
})

test('新旧 locatorToPosition / clampProgressionForBackend / tocMarkers 在边界样本上结果一致', () => {
  const samplePositions: EpubPosition[] = [
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 1, progression: 0, totalProgression: 0 } },
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 2, progression: 0.35, totalProgression: 0.17 } },
    { href: 'OPS/ch1.xhtml', type: 'application/xhtml+xml', locations: { position: 3, progression: 0.7, totalProgression: 0.35 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 4, progression: 0.1, totalProgression: 0.5 } },
    { href: 'OPS/ch2.xhtml', type: 'application/xhtml+xml', locations: { position: 5, progression: 0.8, totalProgression: 0.85 } },
    { href: 'OPS/ch3.xhtml', type: 'application/xhtml+xml', locations: { position: 6, progression: 0, totalProgression: 1 } },
  ]
  const sampleToc: RawWebPubLink[] = [
    { title: '第一章', href: 'OPS/ch1.xhtml#top' },
    { title: '第一章重复段', href: 'OPS/ch1.xhtml#dup' },
    { title: '   ', href: 'OPS/ch2.xhtml' },
    { title: '第二章', href: 'OPS/ch2.xhtml#start' },
    { title: '缺失章节', href: 'OPS/missing.xhtml' },
    { title: '第三章', href: 'OPS/ch3.xhtml' },
  ]
  const queries: Array<[string, number]> = [
    ['OPS/ch1.xhtml', -0.5],
    ['OPS/ch1.xhtml#anchor', 0],
    ['OPS/ch1.xhtml', 0.3499999],
    ['OPS/ch1.xhtml', 0.35],
    ['OPS/ch1.xhtml', 0.5],
    ['OPS/ch1.xhtml', 0.7],
    ['OPS/ch1.xhtml', 1.2],
    ['OPS/ch2.xhtml', 0],
    ['OPS/ch2.xhtml#sec2', 0.1],
    ['OPS/ch2.xhtml', 0.99],
    ['OPS/ch2.xhtml', Number.NaN],
    ['OPS/unknown.xhtml', 0.4],
    ['OPS/ch3.xhtml', 0.2],
  ]

  for (const [href, prog] of queries) {
    assert.equal(
      locatorToPosition(samplePositions, href, prog),
      legacyLocatorToPosition(samplePositions, href, prog),
      `locatorToPosition mismatch for ${href} @ ${prog}`,
    )
    assert.equal(
      clampProgressionForBackend(samplePositions, href, prog),
      legacyClampProgressionForBackend(samplePositions, href, prog),
      `clampProgressionForBackend mismatch for ${href} @ ${prog}`,
    )
  }
  assert.deepEqual(tocMarkers(sampleToc, samplePositions), legacyTocMarkers(sampleToc, samplePositions))

  // Empty and single-position cases
  assert.equal(locatorToPosition([], 'OPS/ch1.xhtml', 0.5), 1)
  assert.equal(clampProgressionForBackend([], 'OPS/ch1.xhtml', 0.5), 0.5)
  assert.deepEqual(tocMarkers(sampleToc, []), [])
  const single: EpubPosition[] = [
    { href: 'OPS/only.xhtml', type: 'application/xhtml+xml', locations: { position: 1, progression: 0, totalProgression: 0 } },
  ]
  assert.equal(locatorToPosition(single, 'OPS/only.xhtml', 0.5), 1)
  assert.deepEqual(
    tocMarkers([{ title: '唯一章', href: 'OPS/only.xhtml' }], single),
    legacyTocMarkers([{ title: '唯一章', href: 'OPS/only.xhtml' }], single),
  )
})

test('3,000 条目录 × 30,000 个位置：tocMarkers + 全目录 locatorToPosition 在 500 ms 内完成', () => {
  const tocCount = 3000
  const perChapter = 10
  const totalPositions = tocCount * perChapter
  const positions: EpubPosition[] = new Array(totalPositions)
  const toc: RawWebPubLink[] = new Array(tocCount)

  let posNum = 1
  for (let c = 0; c < tocCount; c++) {
    const href = `OEBPS/Text/ch${String(c + 1).padStart(4, '0')}.xhtml`
    toc[c] = { title: `第 ${c + 1} 章`, href: `${href}#p1` }
    for (let k = 0; k < perChapter; k++) {
      positions[posNum - 1] = {
        href,
        type: 'application/xhtml+xml',
        locations: {
          position: posNum,
          progression: k / perChapter,
          totalProgression: (posNum - 1) / (totalPositions - 1),
        },
      }
      posNum++
    }
  }

  const start = performance.now()
  const markers = tocMarkers(toc, positions)
  const resolved = toc.map(entry => locatorToPosition(positions, entry.href ?? '', 0))
  const elapsedMs = performance.now() - start

  console.log(`PERF_3000x30000_MS=${elapsedMs.toFixed(2)}`)
  assert.equal(markers.length, tocCount)
  assert.equal(resolved[0], 1)
  assert.equal(resolved[1499], 14991)
  assert.equal(resolved[2999], 29991)
  assert.ok(elapsedMs < 500, `Expected < 500ms, got ${elapsedMs.toFixed(2)}ms`)
})

test('buildTocTitleMap 与 sampleRulerMarkers 行为正确', () => {
  const titleMap = buildTocTitleMap([
    { title: '第一章', href: 'OPS/ch1.xhtml#top' },
    { title: '第一章重复', href: 'OPS/ch1.xhtml#sub' },
    {
      title: '第二章',
      href: 'OPS/ch2.xhtml',
      children: [
        { title: '第二节', href: 'OPS/ch2-1.xhtml#p1' },
        { title: '重复忽略', href: 'OPS/ch2.xhtml#bottom' },
      ],
    },
  ])
  assert.equal(titleMap.get('OPS/ch1.xhtml'), '第一章')
  assert.equal(titleMap.get('OPS/ch2.xhtml'), '第二章')
  assert.equal(titleMap.get('OPS/ch2-1.xhtml'), '第二节')
  assert.equal(titleMap.get('OPS/missing.xhtml'), undefined)

  const short = Array.from({ length: 12 }, (_, i) => ({ ratio: i / 11, title: `c${i}` }))
  assert.equal(sampleRulerMarkers(short), short)

  const long = Array.from({ length: 2345 }, (_, i) => ({ ratio: i / 2344, title: `c${i}` }))
  const sampled = sampleRulerMarkers(long)
  assert.ok(sampled.length <= 24, `expected <= 24 markers, got ${sampled.length}`)
  assert.ok(sampled.length >= 15, `expected >= 15 markers, got ${sampled.length}`)
  assert.equal(sampled[0], long[0])
})
