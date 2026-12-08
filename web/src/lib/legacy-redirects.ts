import type { LocationQuery, RouteRecordRaw } from 'vue-router'

function readerQuery(query: LocationQuery) {
  const { context, contextId, ...rest } = query
  if (context === 'READLIST' && typeof contextId === 'string' && contextId) {
    return { context: 'readlist:' + contextId, ...rest }
  }
  return query
}

export const legacyRedirects: RouteRecordRaw[] = [
  {
    path: '/book/:id',
    redirect: to => ({ name: 'book', params: { id: to.params.id }, query: to.query, hash: to.hash }),
  },
  {
    path: '/book/:id/read',
    redirect: to => ({ name: 'reader', params: { id: to.params.id }, query: readerQuery(to.query), hash: to.hash }),
  },
  {
    path: '/book/:id/read-epub',
    redirect: to => ({ name: 'reader-epub', params: { id: to.params.id }, query: readerQuery(to.query), hash: to.hash }),
  },
  {
    path: '/oneshot/:id',
    redirect: to => ({ name: 'series', params: { id: to.params.id }, query: to.query, hash: to.hash }),
  },
  {
    path: '/libraries/:id/:tab(series|overview|recommended)',
    redirect: to => ({ name: 'library', params: { id: to.params.id }, query: to.query, hash: to.hash }),
  },
  {
    path: '/libraries/:id/overview/:section(keep_reading|on_deck|recently_released_books|recently_added_books|recently_added_series|recently_updated_series|recently_read_books)',
    redirect: to => ({ name: 'library', params: { id: to.params.id }, query: to.query, hash: to.hash }),
  },
  {
    path: '/libraries/:id/:tab(collections|readlists)',
    redirect: to => ({ name: String(to.params.tab), query: to.query, hash: to.hash }),
  },
  {
    // `/libraries/pinned` 与 `/libraries/pinned/books` 现为固定书库合墙；其余旧子路径继续回首页。
    path: '/libraries/pinned/:tab([^b][^/]*|b|b[^o][^/]*|bo|bo[^o][^/]*|boo|boo[^k][^/]*|book|book[^s][^/]*|books[^/]+)',
    redirect: to => ({ name: 'home', query: to.query, hash: to.hash }),
  },
  {
    path: '/libraries/pinned/:first/:rest(.*)+',
    redirect: to => ({ name: 'home', query: to.query, hash: to.hash }),
  },
  {
    path: '/shelf',
    redirect: to => ({ name: 'hidden', query: to.query, hash: to.hash }),
  },
  {
    path: '/review',
    redirect: to => ({ name: 'admin-match', query: to.query, hash: to.hash }),
  },
]
