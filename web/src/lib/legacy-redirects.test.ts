import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createMemoryHistory, createRouter } from 'vue-router'
import { legacyRedirects } from './legacy-redirects.ts'

const Stub = { template: '<div />' }

function makeRouter() {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/', name: 'home', component: Stub },
      { path: '/libraries/:id', name: 'library', component: Stub },
      { path: '/libraries/:id/books', name: 'library-books', component: Stub },
      { path: '/series/:id', name: 'series', component: Stub },
      { path: '/books/:id', name: 'book', component: Stub },
      { path: '/books/:id/read', name: 'reader', component: Stub },
      { path: '/books/:id/read/epub', name: 'reader-epub', component: Stub },
      { path: '/collections', name: 'collections', component: Stub },
      { path: '/readlists', name: 'readlists', component: Stub },
      { path: '/hidden', name: 'hidden', component: Stub },
      { path: '/admin/match', name: 'admin-match', component: Stub },
      ...legacyRedirects,
    ],
  })
}

test('旧版网址重定向到对应新路由并保留查询参数与锚点', async () => {
  const cases: Array<[string, string]> = [
    ['/book/B1?page=3&context=readlist:R1', '/books/B1?page=3&context=readlist:R1'],
    ['/book/B1/read?page=5&incognito=true', '/books/B1/read?page=5&incognito=true'],
    ['/book/B1/read?context=READLIST&contextId=R1&page=5#end', '/books/B1/read?context=readlist:R1&page=5#end'],
    ['/book/B1/read-epub?context=READLIST&contextId=R1&incognito=true', '/books/B1/read/epub?context=readlist:R1&incognito=true'],
    ['/book/B1/read?context=READLIST', '/books/B1/read?context=READLIST'],
    ['/book/B1/read-epub?page=9#loc', '/books/B1/read/epub?page=9#loc'],
    ['/oneshot/S1?focusBook=B1', '/series/S1?focusBook=B1'],
    ['/libraries/L1/series?tag=abc', '/libraries/L1?tag=abc'],
    ['/libraries/L1/overview?tag=abc', '/libraries/L1?tag=abc'],
    ['/libraries/L1/recommended?tag=abc', '/libraries/L1?tag=abc'],
    ['/libraries/L1/collections?page=2', '/collections?page=2'],
    ['/libraries/L1/readlists#entries', '/readlists#entries'],
    ['/libraries/pinned', '/libraries/pinned'],
    ['/libraries/pinned?overview=new', '/libraries/pinned?overview=new'],
    ['/libraries/pinned/books?overview=new', '/libraries/pinned/books?overview=new'],
    ['/libraries/pinned/recent?from=old', '/?from=old'],
    ['/libraries/pinned/foo/bar?x=1', '/?x=1'],
    ['/shelf?library=L1', '/hidden?library=L1'],
    ['/review?source=ehentai', '/admin/match?source=ehentai'],
  ]

  for (const [from, expected] of cases) {
    const router = makeRouter()
    await router.push(from)
    await router.isReady()
    assert.equal(router.currentRoute.value.fullPath, expected, `${from} -> ${expected}`)
  }
})
