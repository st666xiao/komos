import { ref, shallowRef, watch } from 'vue'
import { createRouter, createWebHistory, type RouteLocationNormalized, type RouteRecordRaw } from 'vue-router'
import { ApiError, describeApiError, onSessionExpired } from './api/client'
import { getClaim } from './api/claim'
import { loadNovelFeatures, novelEnabled, resetNovelFeatures } from './api/novel'
import { loadSources, resetSources } from './api/plugins'
import { getMe, signOut, type User } from './api/users'
import { clearUserAppearance, setAppearanceRouteMode } from './lib/appearance'
import { legacyRedirects } from './lib/legacy-redirects'
import Home from './pages/Home.vue'
import Shelf from './pages/Shelf.vue'
import LibraryBooks from './pages/LibraryBooks.vue'
import Search from './pages/Search.vue'
import Readlists from './pages/Readlists.vue'
import ReadlistDetail from './pages/ReadlistDetail.vue'
import BookDetail from './pages/BookDetail.vue'
import SeriesDetail from './pages/SeriesDetail.vue'
import Login from './pages/Login.vue'
import Setup from './pages/Setup.vue'
// The two readers pull in the page canvas and Readium; load them on first open
// so the shell and library pages do not pay for them.
const Reader = () => import('./pages/Reader.vue')
const ReaderEpub = () => import('./pages/ReaderEpub.vue')

const placeholders: RouteRecordRaw[] = [
  { path: '/series/:id', name: 'series', component: SeriesDetail },
  { path: '/books/:id', name: 'book', component: BookDetail },
  { path: '/books/:id/read', name: 'reader', component: Reader, meta: { immersive: true } },
  { path: '/books/:id/read/epub', name: 'reader-epub', component: ReaderEpub, meta: { immersive: true } },
  { path: '/search', name: 'search', component: Search },
  { path: '/readlists', name: 'readlists', component: Readlists },
  { path: '/readlists/:id', name: 'readlist', component: ReadlistDetail },
  { path: '/me/:section(devices|api-keys|logins|account|reading|display|appearance)?', name: 'me', component: () => import('./pages/Me.vue') },
  { path: '/admin/match', name: 'admin-match', component: () => import('./pages/ExternalMatch.vue'), meta: { admin: true } },
  { path: '/admin/:section(.*)?', name: 'admin', component: () => import('./pages/Admin.vue'), meta: { admin: true } },
  { path: '/rank', name: 'rank', component: () => import('./pages/Rank.vue') },
  { path: '/sieve', name: 'sieve', component: () => import('./pages/Sieve.vue') },
  { path: '/hidden', name: 'hidden', component: () => import('./pages/PersonalLists.vue') },
  { path: '/creators', redirect: { name: 'creators-authors' } },
  { path: '/creators/authors', name: 'creators-authors', component: () => import('./pages/CreatorsIndex.vue'), meta: { creatorKind: 'author' } },
  { path: '/creators/circles', name: 'creators-circles', component: () => import('./pages/CreatorsIndex.vue'), meta: { creatorKind: 'circle' } },
  { path: '/authors/:name', name: 'author', component: () => import('./pages/AuthorDetail.vue') },
  { path: '/circles/:name', name: 'circle', component: () => import('./pages/CircleDetail.vue') },
  { path: '/libraries/:id/doujin/parodies', name: 'doujin-parodies', component: () => import('./pages/DoujinBrowse.vue'), meta: { doujinKind: 'parodies' } },
  { path: '/libraries/:id/doujin/parodies/:name', name: 'doujin-parodies-detail', component: () => import('./pages/DoujinBrowseDetail.vue'), meta: { doujinKind: 'parodies' } },
  { path: '/libraries/:id/doujin/events', name: 'doujin-events', component: () => import('./pages/DoujinBrowse.vue'), meta: { doujinKind: 'events' } },
  { path: '/libraries/:id/doujin/events/:name', name: 'doujin-events-detail', component: () => import('./pages/DoujinBrowseDetail.vue'), meta: { doujinKind: 'events' } },
  { path: '/libraries/:id/doujin/translators', name: 'doujin-translators', component: () => import('./pages/DoujinBrowse.vue'), meta: { doujinKind: 'translators' } },
  { path: '/libraries/:id/doujin/translators/:name', name: 'doujin-translators-detail', component: () => import('./pages/DoujinBrowseDetail.vue'), meta: { doujinKind: 'translators' } },
  { path: '/sources', name: 'sources', component: Home, meta: { sources: true } },
  { path: '/sources/saves', name: 'source-saves', component: () => import('./pages/SourceSaves.vue'), meta: { sources: true, admin: true } },
  { path: '/sources/:id', name: 'source-browse', component: () => import('./pages/SourceBrowse.vue'), meta: { sources: true } },
  { path: '/sources/:id/item', name: 'source-item', component: () => import('./pages/SourceItem.vue'), meta: { sources: true } },
  { path: '/sources/:id/read', name: 'source-reader', component: Reader, meta: { sources: true, immersive: true } },
  { path: '/novel', name: 'novel-shelf', component: () => import('./pages/NovelShelf.vue'), meta: { novel: true } },
  { path: '/novel/search', name: 'novel-search', component: () => import('./pages/NovelSearch.vue'), meta: { novel: true } },
  { path: '/novel/explore', name: 'novel-explore', component: () => import('./pages/NovelExplore.vue'), meta: { novel: true } },
  { path: '/novel/books/:id', name: 'novel-book', component: () => import('./pages/NovelBookDetail.vue'), meta: { novel: true } },
  { path: '/novel/books/:id/read/:chapter', name: 'novel-reader', component: () => import('./pages/NovelReader.vue'), meta: { novel: true, immersive: true } },
  { path: '/novel/sources', name: 'novel-sources', component: () => import('./pages/NovelSources.vue'), meta: { novel: true, admin: true } },
  { path: '/novel/sources/import', name: 'novel-sources-import', component: () => import('./pages/NovelSourceImport.vue'), meta: { novel: true, admin: true } },
]

export const router = createRouter({
  history: createWebHistory(),
  scrollBehavior(to, from, saved) {
    if (saved) return saved
    if (to.hash && to.meta.admin) return { el: to.hash, top: 72 }
    if (to.path !== from.path) return { top: 0 }
  },
  routes: [
    { path: '/', name: 'home', component: Home },
    { path: '/login', name: 'login', component: Login, meta: { public: true } },
    { path: '/setup', name: 'setup', component: Setup, meta: { public: true } },
    { path: '/libraries', redirect: { name: 'library', params: { id: 'all' } } },
    { path: '/libraries/:id', name: 'library', component: Shelf },
    { path: '/libraries/:id/books', name: 'library-books', component: LibraryBooks },
    { path: '/collections', name: 'collections', component: Shelf },
    { path: '/collections/:id', name: 'collection', component: Shelf },
    ...placeholders,
    ...legacyRedirects,
    { path: '/:pathMatch(.*)*', name: 'not-found', component: () => import('./components/layout/PageNotFound.vue') },
  ],
})

export const currentUser = shallowRef<User | null>(null)
watch(() => currentUser.value?.id, resetSources, { flush: 'sync' })
export const navigationError = ref('')
let claimed = false

export async function logoutCurrentUser() {
  try {
    await signOut()
  } catch (error) {
    if (!(error instanceof ApiError) || error.status !== 401) throw error
  }
  currentUser.value = null
  resetNovelFeatures()
  clearUserAppearance()
  await router.replace({ name: 'login' })
}

function loginLocation(to: RouteLocationNormalized) {
  return { name: 'login', query: { redirect: to.fullPath }, replace: true }
}

export function loginDestination(redirect: unknown) {
  if (typeof redirect !== 'string' || !/^\/(?![\/\\])/.test(redirect)) return { name: 'home' }
  try {
    if (new URL(redirect, window.location.origin).origin !== window.location.origin) return { name: 'home' }
  } catch {
    return { name: 'home' }
  }
  const destination = router.resolve(redirect)
  if (destination.meta.public || destination.matched.some(record => record.redirect)) return { name: 'home' }
  return destination.fullPath
}

onSessionExpired(() => {
  currentUser.value = null
  resetNovelFeatures()
  clearUserAppearance()
  const route = router.currentRoute.value
  if (route.name !== 'login') void router.replace(loginLocation(route))
})

router.beforeEach(async to => {
  navigationError.value = ''
  try {
    if (!claimed) claimed = (await getClaim()).isClaimed
    if (!claimed) return to.name === 'setup' ? true : { name: 'setup', replace: true }
    if (to.name === 'setup') return { name: 'login', replace: true }
    if (to.meta.public) return true

    if (!currentUser.value) {
      try {
        currentUser.value = await getMe()
      } catch (error) {
        if (error instanceof ApiError && error.status === 401) {
          clearUserAppearance()
          return loginLocation(to)
        }
        throw error
      }
    }
    await loadNovelFeatures()
    if (to.meta.novel && !novelEnabled.value) return { name: 'home', replace: true }
    if (to.meta.admin && !currentUser.value.roles.includes('ADMIN')) return { name: 'home', replace: true }
    if (to.meta.sources) {
      const visible = await loadSources()
      if (to.name === 'sources') return visible.length
        ? { name: 'source-browse', params: { id: visible[0].id }, replace: true }
        : { name: 'home', replace: true }
      if (to.params.id && !visible.some(source => source.id === to.params.id)) return { name: 'home', replace: true }
    } else {
      await loadSources().catch(() => {})
    }
    if (to.path === '/admin/tasks/history' || (to.params.section === 'tasks' && to.hash === '#history')) {
      return { path: '/admin/history', query: to.query, replace: true }
    }
    return true
  } catch (error) {
    navigationError.value = describeApiError(error)
    return false
  }
})

router.afterEach((to, from, failure) => {
  if (failure) return
  setAppearanceRouteMode({
    suspended: Boolean(to.meta.immersive),
    publicOnly: Boolean(to.meta.public),
  })
  if (to.meta.immersive && from.name && !from.meta.public && !from.meta.immersive) {
    history.replaceState({ ...history.state, readerSource: from.fullPath }, '')
  }
})
