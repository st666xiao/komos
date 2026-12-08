<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { countBooks } from '../../api/books'
import { listAuthors, listCircles } from '../../api/creators'
import { listDoujinBrowse } from '../../api/doujin'
import { creatorsRoute, doujinBrowseRoute, libraryBooksRoute, libraryRoute } from '../../lib/catalog'
import { t } from '../../i18n'
import { wallLibraryScope } from '../../lib/shelf-wall'

const props = withDefaults(defineProps<{ library?: string; doujin?: boolean }>(), { library: 'all', doujin: false })
const route = useRoute()
const authorCount = ref<number>()
const circleCount = ref<number>()
const bookCount = ref<number>()
const parodyCount = ref<number>()
const eventCount = ref<number>()
const libraryScope = computed(() => wallLibraryScope(props.library))
let controller: AbortController | undefined
onUnmounted(() => controller?.abort())

watch([() => props.library, () => props.doujin, libraryScope], async ([library, isDoujin, scope]) => {
  controller?.abort()
  controller = new AbortController()
  const { signal } = controller
  if (library === 'pinned') {
    bookCount.value = undefined
    if (scope) {
      try {
        const count = await countBooks(scope, signal)
        if (!signal.aborted) bookCount.value = count
      } catch { /* The navigation still works without counts. */ }
    }
    return
  }
  const query = new URLSearchParams({ size: '1' })
  if (library && library !== 'all') query.set('library_id', library)
  const djQuery = new URLSearchParams({ size: '1' })
  if (library && library !== 'all') djQuery.append('libraryId', library)
  try {
    const [authors, circles, books, parodies, events] = await Promise.all([
      listAuthors(query, controller.signal),
      listCircles(query, controller.signal),
      countBooks(library, controller.signal),
      isDoujin ? listDoujinBrowse('parodies', djQuery, controller.signal).catch(() => undefined) : Promise.resolve(undefined),
      isDoujin ? listDoujinBrowse('events', djQuery, controller.signal).catch(() => undefined) : Promise.resolve(undefined),
    ])
    if (controller.signal.aborted) return
    authorCount.value = authors.totalElements
    circleCount.value = circles.totalElements
    bookCount.value = books
    parodyCount.value = parodies?.totalElements
    eventCount.value = events?.totalElements
  } catch {
    // Ignore transient aborts or background count errors in nav bar.
  }
}, { immediate: true })
</script>

<template>
  <nav class="triage-nav" :aria-label="t('triageNav')">
    <template v-if="library === 'pinned'">
      <RouterLink :to="libraryRoute(library)">{{ t('triageWall') }}</RouterLink>
      <RouterLink :to="libraryBooksRoute(library)">
        {{ t('triageBooks') }}<b v-if="bookCount !== undefined">{{ bookCount.toLocaleString('en-US') }}</b>
      </RouterLink>
    </template>
    <template v-else-if="doujin">
      <RouterLink
        :to="{ name: 'library', params: { id: library }, query: { view: 'series' } }"
        active-class=""
        exact-active-class=""
        :class="{ active: route.name === 'library' && route.query.view === 'series' }"
      >
        {{ t('triageWall') }}
      </RouterLink>
      <RouterLink
        :to="libraryRoute(library)"
        active-class=""
        exact-active-class=""
        :class="{ active: route.name === 'library' && route.query.view !== 'series' }"
      >
        {{ t('triageBooks') }}<b v-if="bookCount !== undefined">{{ bookCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="doujinBrowseRoute('parodies', library)" :class="{ active: route.name === 'doujin-parodies' || route.name === 'doujin-parodies-detail' }">
        原作<b v-if="parodyCount !== undefined">{{ parodyCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="doujinBrowseRoute('events', library)" :class="{ active: route.name === 'doujin-events' || route.name === 'doujin-events-detail' }">
        展会<b v-if="eventCount !== undefined">{{ eventCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="creatorsRoute('circle', library)" :class="{ active: route.name === 'creators-circles' }">
        {{ t('creatorsCircles') }}<b v-if="circleCount !== undefined">{{ circleCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="doujinBrowseRoute('translators', library)" :class="{ active: route.name === 'doujin-translators' || route.name === 'doujin-translators-detail' }">
        汉化组
      </RouterLink>
    </template>
    <template v-else>
      <RouterLink :to="libraryRoute(library)">{{ t('triageWall') }}</RouterLink>
      <RouterLink :to="libraryBooksRoute(library)">
        {{ t('triageBooks') }}<b v-if="bookCount !== undefined">{{ bookCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="{ name: 'sieve', query: library === 'all' ? {} : { library } }">{{ t('triageSieve') }}</RouterLink>
      <RouterLink :to="{ name: 'hidden', query: library === 'all' ? {} : { library } }">{{ t('triageList') }}</RouterLink>
      <RouterLink :to="creatorsRoute('author', library)" :class="{ active: route.name === 'creators-authors' }">
        {{ t('creatorsAuthors') }}<b v-if="authorCount !== undefined">{{ authorCount.toLocaleString('en-US') }}</b>
      </RouterLink>
      <RouterLink :to="creatorsRoute('circle', library)" :class="{ active: route.name === 'creators-circles' }">
        {{ t('creatorsCircles') }}<b v-if="circleCount !== undefined">{{ circleCount.toLocaleString('en-US') }}</b>
      </RouterLink>
    </template>
  </nav>
</template>

<style scoped>
.triage-nav { display: flex; gap: 4px; margin-block: 8px 14px; border-bottom: 1px solid var(--ink); overflow-x: auto; max-width: 100%; scrollbar-width: thin; }
.triage-nav a { display: inline-flex; align-items: center; gap: 5px; min-height: 44px; padding-inline: 16px; border-bottom: 3px solid transparent; font-weight: 600; white-space: nowrap; flex: none; }
.triage-nav a b { font: 400 11px var(--mono); color: var(--faint); }
.triage-nav a:hover, .triage-nav .router-link-exact-active, .triage-nav a.active { color: var(--hanko); }
.triage-nav .router-link-exact-active, .triage-nav a.active { border-bottom-color: var(--hanko); }
@container room (max-width: 720px) {
  .triage-nav a { padding-inline: 12px; }
}
</style>
