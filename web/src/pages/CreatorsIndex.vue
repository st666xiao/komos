<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { bookThumbnail } from '../api/books'
import { describeApiError } from '../api/client'
import {
  listAuthors,
  listCircles,
  listMissingProfiles,
  type AuthorSummary,
  type CircleSummary,
  type CreatorInitial,
  type CreatorKind,
} from '../api/creators'
import { listLibraries, type Library } from '../api/libraries'
import CoverImage from '../components/catalog/CoverImage.vue'
import MissingProfilesDialog from '../components/creators/MissingProfilesDialog.vue'
import TriageNav from '../components/triage/TriageNav.vue'
import { t } from '../i18n'
import { authorRoute, circleRoute } from '../lib/catalog'
import { formatCircleMembers } from '../lib/creators'
import { currentUser } from '../router'

const PAGE_SIZE = 60

const route = useRoute()
const router = useRouter()
const kind = computed<CreatorKind>(() => route.meta.creatorKind === 'circle' ? 'circle' : 'author')
const libraryId = computed(() => typeof route.query.library === 'string' && route.query.library.trim() ? route.query.library.trim() : 'all')

const searchInput = ref('')
const searchQuery = ref('')
const sortBy = ref<'booksCount,desc' | 'name,asc' | 'latestDate,desc'>('booksCount,desc')
const selectedInitial = ref('')
const libraries = ref<Library[]>([])
const initials = ref<CreatorInitial[]>([])
const authors = ref<AuthorSummary[]>([])
const circles = ref<CircleSummary[]>([])
const page = ref(0)
const totalPages = ref(0)
const loading = ref(false)
const loadingMore = ref(false)
const error = ref('')
const sentinel = ref<HTMLElement>()
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))
const missingCount = ref<number>()
const missingOpen = ref(false)

const lifecycle = new AbortController()
let fetchController: AbortController | undefined
let missingController: AbortController | undefined
let searchTimer: number | undefined
let observer: IntersectionObserver | undefined

onUnmounted(() => {
  lifecycle.abort()
  fetchController?.abort()
  missingController?.abort()
  window.clearTimeout(searchTimer)
  observer?.disconnect()
})

void listLibraries(lifecycle.signal)
  .then(rows => { if (!lifecycle.signal.aborted) libraries.value = rows })
  .catch(() => {})

const hasMore = computed(() => page.value + 1 < totalPages.value)
const items = computed(() => kind.value === 'author' ? authors.value : circles.value)

function setLibrary(next: string) {
  void router.replace({
    name: kind.value === 'circle' ? 'creators-circles' : 'creators-authors',
    query: next === 'all' ? {} : { library: next },
  })
}

function setSort(next: 'booksCount,desc' | 'name,asc' | 'latestDate,desc') {
  if (sortBy.value === next) return
  sortBy.value = next
  void fetchPage(0, false)
}

function setInitial(next: string) {
  selectedInitial.value = selectedInitial.value === next ? '' : next
  void fetchPage(0, false)
}

watch(searchInput, value => {
  window.clearTimeout(searchTimer)
  searchTimer = window.setTimeout(() => {
    const trimmed = value.trim()
    if (searchQuery.value !== trimmed) {
      searchQuery.value = trimmed
      void fetchPage(0, false)
    }
  }, 180)
})

function submitSearch() {
  window.clearTimeout(searchTimer)
  searchQuery.value = searchInput.value.trim()
  void fetchPage(0, false)
}

async function fetchPage(targetPage: number, append: boolean) {
  fetchController?.abort()
  fetchController = new AbortController()
  const { signal } = fetchController

  if (append) loadingMore.value = true
  else {
    loading.value = true
    error.value = ''
  }

  const query = new URLSearchParams({
    sort: sortBy.value,
    page: String(targetPage),
    size: String(PAGE_SIZE),
  })
  if (libraryId.value !== 'all') query.set('library_id', libraryId.value)
  if (searchQuery.value) query.set('search', searchQuery.value)
  if (selectedInitial.value) query.set('initial', selectedInitial.value)

  try {
    if (kind.value === 'author') {
      const data = await listAuthors(query, signal)
      if (signal.aborted) return
      authors.value = append ? [...authors.value, ...data.content] : data.content
      initials.value = data.initials ?? []
      page.value = targetPage
      totalPages.value = data.totalPages
    } else {
      const data = await listCircles(query, signal)
      if (signal.aborted) return
      circles.value = append ? [...circles.value, ...data.content] : data.content
      initials.value = data.initials ?? []
      page.value = targetPage
      totalPages.value = data.totalPages
    }
    await nextTick()
    setupObserver()
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) {
      loading.value = false
      loadingMore.value = false
    }
  }
}

function loadNext() {
  if (loading.value || loadingMore.value || !hasMore.value) return
  void fetchPage(page.value + 1, true)
}

function setupObserver() {
  observer?.disconnect()
  if (!sentinel.value || !hasMore.value) return
  observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting)) loadNext()
  }, { rootMargin: '240px' })
  observer.observe(sentinel.value)
}

watch(sentinel, () => setupObserver())

async function loadMissingCount() {
  missingController?.abort()
  if (!admin.value) {
    missingCount.value = undefined
    return
  }
  missingController = new AbortController()
  const { signal } = missingController
  const query = new URLSearchParams({ page: '0', size: '1' })
  if (libraryId.value !== 'all') query.set('library_id', libraryId.value)
  try {
    const res = await listMissingProfiles(kind.value, query, signal)
    if (!signal.aborted) missingCount.value = res.totalElements
  } catch {
    if (!signal.aborted) missingCount.value = undefined
  }
}

watch([kind, libraryId], () => {
  selectedInitial.value = ''
  authors.value = []
  circles.value = []
  missingOpen.value = false
  void fetchPage(0, false)
}, { immediate: true })

watch([kind, libraryId, admin], () => {
  void loadMissingCount()
}, { immediate: true })
</script>

<template>
  <article class="creators-page">
    <TriageNav :library="libraryId" />

    <div class="idx-head">
      <h1>{{ kind === 'author' ? t('creatorsAuthors') : t('creatorsCircles') }}</h1>
      <span class="meta">{{ t('creatorsSubtitle') }}</span>
      <button
        v-if="admin && missingCount !== undefined"
        type="button"
        class="cr-chip idx-missing-btn"
        @click="missingOpen = true"
      >{{ t('creatorMissingButton', { count: missingCount }) }}</button>
    </div>

    <div class="idx-tools">
      <input
        v-model="searchInput"
        type="search"
        :placeholder="kind === 'author' ? t('creatorsSearchAuthors') : t('creatorsSearchCircles')"
        :aria-label="kind === 'author' ? t('creatorsSearchAuthors') : t('creatorsSearchCircles')"
        @keydown.enter.prevent="submitSearch"
      >
      <span class="cr-seg">
        <button type="button" :aria-pressed="sortBy === 'booksCount,desc'" @click="setSort('booksCount,desc')">{{ t('creatorsSortWorks') }}</button>
        <button type="button" :aria-pressed="sortBy === 'name,asc'" @click="setSort('name,asc')">{{ t('creatorsSortName') }}</button>
        <button type="button" :aria-pressed="sortBy === 'latestDate,desc'" @click="setSort('latestDate,desc')">{{ t('creatorsSortRecent') }}</button>
      </span>
      <span v-if="libraries.length" class="cr-seg">
        <button type="button" :aria-pressed="libraryId === 'all'" @click="setLibrary('all')">{{ t('allLibraries') }}</button>
        <button v-for="lib in libraries" :key="lib.id" type="button" :aria-pressed="libraryId === lib.id" @click="setLibrary(lib.id)">{{ lib.name }}</button>
      </span>
    </div>

    <nav v-if="initials.length" class="letters" :aria-label="t('creatorsAllLetters')">
      <button type="button" :class="{ on: selectedInitial === '' }" @click="setInitial('')">{{ t('creatorsAllLetters') }}</button>
      <button v-for="item in initials" :key="item.key" type="button" :class="{ on: selectedInitial === item.key }" @click="setInitial(item.key)">
        {{ item.label }}
      </button>
    </nav>

    <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
    <p v-else-if="loading && !items.length" class="fr-message" role="status">{{ t('loading') }}</p>
    <p v-else-if="!items.length" class="fr-message">{{ t('creatorsEmpty') }}</p>

    <div v-if="kind === 'author' && authors.length" class="people">
      <RouterLink
        v-for="person in authors"
        :key="person.name"
        class="person"
        :to="authorRoute(person.name, libraryId)"
      >
        <span class="fan" aria-hidden="true">
          <span v-for="bookId in (person.coverBookIds.length ? person.coverBookIds.slice(0, 3) : [''])" :key="bookId" class="cr-cov">
            <CoverImage :src="bookId ? bookThumbnail(bookId) : undefined" />
          </span>
        </span>
        <span class="person-body">
          <h3>{{ person.name }}</h3>
          <span class="aka">{{ person.aliases.length ? t('creatorsAlsoKnownAs') + ' ' + person.aliases.join(' · ') : '\u00a0' }}</span>
          <span class="nums">
            <span><b>{{ person.booksCount }}</b>{{ t('creatorsBookUnit') }}</span>
            <span><b>{{ person.seriesCount }}</b>{{ t('creatorsSeriesUnit') }}</span>
          </span>
          <span class="circle">{{ t('creatorsCirclePrefix') }} {{ person.primaryCircle || t('creatorsNoCircle') }}</span>
        </span>
      </RouterLink>
    </div>

    <div v-if="kind === 'circle' && circles.length" class="people">
      <RouterLink
        v-for="circle in circles"
        :key="circle.name"
        class="person"
        :to="circleRoute(circle.name, libraryId)"
      >
        <span class="fan" aria-hidden="true">
          <span v-for="bookId in (circle.coverBookIds.length ? circle.coverBookIds.slice(0, 3) : [''])" :key="bookId" class="cr-cov">
            <CoverImage :src="bookId ? bookThumbnail(bookId) : undefined" />
          </span>
        </span>
        <span class="person-body">
          <h3>{{ circle.name }}</h3>
          <span class="aka">{{ circle.aliases.length ? t('creatorsAlsoKnownAs') + ' ' + circle.aliases.join(' · ') : '\u00a0' }}</span>
          <span class="nums">
            <span><b>{{ circle.booksCount }}</b>{{ t('creatorsBookUnit') }}</span>
          </span>
          <span class="circle">{{ t('creatorsMemberPrefix') }} {{ formatCircleMembers(circle.members, circle.membersCount) }}</span>
        </span>
      </RouterLink>
    </div>

    <button
      v-if="hasMore"
      ref="sentinel"
      type="button"
      class="more-sentinel"
      :disabled="loadingMore"
      @click="loadNext"
    >{{ loadingMore ? t('loading') : t('creatorsLoadMore') }}</button>

    <MissingProfilesDialog
      v-if="missingOpen && admin"
      :kind="kind"
      :library="libraryId === 'all' ? undefined : libraryId"
      @close="missingOpen = false"
    />
  </article>
</template>

<style scoped src="../styles/creators.css"></style>
