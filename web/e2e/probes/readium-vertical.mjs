import assert from 'node:assert/strict'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { chromium } from '@playwright/test'
import { createServer } from 'vite'
// 在独立的 npm 临时目录执行，避免把未通过的 SDK 加入应用依赖。
const root = await mkdtemp(join(process.cwd(), 'readium-vertical-'))
let server
try {
  await mkdir(join(root, 'public/book'), { recursive: true })
  await writeFile(join(root, 'index.html'), `<!doctype html>
<html lang="zh"><meta charset="utf-8"><title>Readium EPUB 竖排探针</title>
<link rel="icon" href="data:,">
<div style="width:720px;height:480px;"><div id="reader" style="position:relative;height:100%"></div></div>
<script type="module" src="/probe.mjs"></script>
</html>`)
  await writeFile(join(root, 'probe.mjs'), `import { EpubNavigator, EpubPreferences } from '@readium/navigator'
import { HttpFetcher, Locator, Manifest, Publication } from '@readium/shared'

const readingOrder = ['chapter-1.xhtml', 'chapter-2.xhtml'].map(href => ({
  href, type: 'application/xhtml+xml',
}))
const positions = readingOrder.flatMap((item, chapter) =>
  Array.from({ length: 8 }, (_, index) => Locator.deserialize({
    ...item,
    locations: { progression: index / 8, position: chapter * 8 + index + 1, totalProgression: (chapter * 8 + index) / 16 },
  })),
)
const direction = new URLSearchParams(location.search).get('direction') ?? 'rtl'
const manifest = Manifest.deserialize({
  metadata: { title: '灯塔与船票', language: 'zh', readingProgression: direction },
  links: [{ rel: 'self', href: location.origin + '/book/manifest.json', type: 'application/webpub+json' }],
  readingOrder,
})
const publication = new Publication({ manifest, fetcher: new HttpFetcher(fetch.bind(window), manifest.baseURL) })
const navigator = new EpubNavigator(document.querySelector('#reader'), publication, {}, positions, positions[0], {
  defaults: {},
  preferences: { scroll: false, columnCount: 1, fontSize: 1.5, backgroundColor: '#f7edce' },
  upgradeInsecureRequests: 'never',
})
window.probe = {
  init: navigator.load().then(ok => { if (!ok) throw new Error('Navigator failed to load') }),
  next: () => new Promise(resolve => navigator.goForward(false, resolve)),
  mode: scroll => navigator.submitPreferences(new EpubPreferences({ scroll })),
  state: () => {
    const wnd = navigator._cframes[0].iframe.contentWindow
    const root = wnd.document.scrollingElement
    return {
      href: navigator.currentLocator.href, progression: navigator.currentLocator.locations.progression,
      layout: navigator.layout, writingMode: wnd.getComputedStyle(root).writingMode,
      background: wnd.getComputedStyle(root).backgroundColor,
      readingSystem: wnd.navigator.epubReadingSystem.layoutStyle,
      viewport: wnd.innerWidth, width: root.scrollWidth, scroll: root.scrollLeft,
    }
  },
}`)
  for (const chapter of [1, 2]) {
    const paragraphs = Array.from({ length: 45 }, (_, index) =>
      '<p>灯塔与船票。夜色落在海面上，值班员沿着石阶走到窗前，看海里的航船经过。段落 ' + index + '。</p>',
    ).join('')
    await writeFile(join(root, 'public/book', 'chapter-' + chapter + '.xhtml'),
      '<?xml version="1.0" encoding="utf-8"?>' +
      '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="zh" lang="zh">' +
      '<head><title>章节 ' + chapter + '</title></head><body><h1>章节 ' + chapter + '</h1>' +
      paragraphs + '</body></html>',
    )
  }

  server = await createServer({ root, logLevel: 'error', server: { host: '127.0.0.1' } })
  await server.listen()
  const browser = await chromium.launch({ channel: 'chrome' })
  try {
    const page = await browser.newPage({ viewport: { width: 1024, height: 768 } })
    const errors = []
    const warnings = new Set()
    page.on('pageerror', error => errors.push(error.message))
    page.on('console', message => {
      if (message.type() === 'error') errors.push(message.text())
      if (message.type() === 'warning') warnings.add(message.text())
    })
    for (const direction of ['ltr', 'rtl']) {
      await page.goto(server.resolvedUrls.local[0] + '?direction=' + direction)
      await page.evaluate(() => window.probe.init)
      const before = await page.evaluate(() => window.probe.state())
      assert.equal(before.writingMode, direction === 'rtl' ? 'vertical-rl' : 'horizontal-tb')
      assert.ok(before.width > 2 * before.viewport, '第一章必须足够长')
      assert.equal(await page.evaluate(() => window.probe.next()), true)
      const after = await page.evaluate(() => window.probe.state())
      await page.evaluate(() => window.probe.mode(true))
      const scrolled = await page.evaluate(() => window.probe.state())
      await page.evaluate(() => window.probe.mode(false))
      const paged = await page.evaluate(() => window.probe.state())
      console.log(JSON.stringify({ direction, before, after, scrolled, paged }, null, 2))
      assert.deepEqual(errors, [])
      for (const warning of warnings) console.warn(warning)
      warnings.clear()
      assert.equal(after.href, before.href, '长章节翻一页后应仍在该章节')
      assert.ok(after.progression > before.progression, '翻页应推进章内位置')
      assert.equal(scrolled.readingSystem, 'scrolling')
      assert.equal(paged.readingSystem, 'paginated')
    }
  } finally { await browser.close() }
} finally {
  await server?.close()
  await rm(root, { recursive: true, force: true })
}
