<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { bookThumbnail } from '../api/books'
import { describeApiError } from '../api/client'
import {
  deleteCreatorAlias,
  getAuthorDetail,
  getCreatorProfile,
  getProfileCandidates,
  listAuthorBooks,
  listAuthorSeries,
  type AuthorDetail,
  type CreatorBook,
  type CreatorProfile,
  type CreatorSeries,
  type ProfileCandidate,
} from '../api/creators'
import { displayTitles, type DisplayTitles } from '../api/ext'
import { getDoujinFacets, listDoujinBooks, type DoujinBookCard, type DoujinFacetItem } from '../api/doujin'
import { appendBooksToReadlist, getReadlist, listReadlists, type ReadList } from '../api/readlists'
import { seriesThumbnail } from '../api/series'
import { canStream } from '../api/users'
import CoverImage from '../components/catalog/CoverImage.vue'
import CreatorProfileHeader from '../components/creators/CreatorProfileHeader.vue'
import EditProfileDialog from '../components/creators/EditProfileDialog.vue'
import MergeAliasDialog from '../components/creators/MergeAliasDialog.vue'
import ProfileCandidatesCard from '../components/creators/ProfileCandidatesCard.vue'
import { t } from '../i18n'
import {
  bookRoute,
  bookTitle,
  circleRoute,
  creatorsRoute,
  libraryRoute,
  readable,
  seriesRoute,
  seriesTitle,
} from '../lib/catalog'
import { formatYearMonth } from '../lib/creators'
import { currentUser } from '../router'

const PAGE_SIZE = 48

const route = useRoute()
const router = useRouter()
const authorName = computed(() => String(route.params.name ?? ''))
const libraryId = computed(() => typeof route.query.library === 'string' && route.query.library.trim() ? route.query.library.trim() : undefined)
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

const detail = ref<AuthorDetail>()
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const view = ref<'series' | 'books'>('series')
const order = ref<'recent' | 'name'>('recent')
const unreadOnly = ref(false)
const parodyFilter = ref('')
const parodyFacets = ref<DoujinFacetItem[]>([])
const parodyBooks = ref<DoujinBookCard[]>([])
const seriesRows = ref<CreatorSeries[]>([])
const bookRows = ref<CreatorBook[]>([])
const worksPage = ref(0)
const worksTotalPages = ref(0)
const loading = ref(true)
const loadingWorks = ref(false)
const error = ref('')
const actionMessage = ref('')
const actionError = ref('')
const openAlias = ref('')
const mergeOpen = ref(false)
const editOpen = ref(false)
const listOpen = ref(false)
const availableLists = ref<ReadList[]>([])
const selectedList = ref('')
const listBusy = ref(false)
const sentinel = ref<HTMLElement>()
const profile = ref<CreatorProfile>()
const candidates = ref<ProfileCandidate[]>([])
const candidatesBound = ref(false)

const lifecycle = new AbortController()
let worksController: AbortController | undefined
let profileController: AbortController | undefined
let observer: IntersectionObserver | undefined

onUnmounted(() => {
  lifecycle.abort()
  worksController?.abort()
  profileController?.abort()
  observer?.disconnect()
})

void displayTitles(lifecycle.signal).then(data => {
  if (!lifecycle.signal.aborted) titles.value = data
}).catch(() => {})

const hasMoreWorks = computed(() => worksPage.value + 1 < worksTotalPages.value)
const displayName = computed(() => detail.value?.name || authorName.value)

async function loadProfileAndCandidates() {
  profileController?.abort()
  profileController = new AbortController()
  const { signal } = profileController
  const targetName = authorName.value
  try {
    const profPromise = getCreatorProfile('author', targetName, signal)
    const candPromise = admin.value
      ? getProfileCandidates('author', targetName, signal)
      : Promise.resolve(undefined)
    const [prof, candRes] = await Promise.all([profPromise, candPromise])
    if (signal.aborted) return
    profile.value = prof
    candidatesBound.value = Boolean(candRes?.alreadyBound)
    candidates.value = candRes?.candidates ?? []
  } catch {
    if (!signal.aborted) {
      candidates.value = []
    }
  }
}

function onProfileSaved(updated: CreatorProfile) {
  profile.value = updated
  if (!updated.hasProfile && admin.value) {
    void loadProfileAndCandidates()
  }
}

function onCandidateAccepted(updated: CreatorProfile) {
  profile.value = updated
  candidates.value = []
  candidatesBound.value = true
}

function onCandidateRejected(tag: string) {
  candidates.value = candidates.value.filter(item => item.tag !== tag)
}

async function loadDetail() {
  loading.value = true
  error.value = ''
  parodyFilter.value = ''
  parodyBooks.value = []
  try {
    detail.value = await getAuthorDetail(authorName.value, libraryId.value, lifecycle.signal)
    const fq = new URLSearchParams({ artist: authorName.value })
    if (libraryId.value) fq.append('libraryId', libraryId.value)
    void getDoujinFacets(fq, lifecycle.signal)
      .then(res => { if (!lifecycle.signal.aborted) parodyFacets.value = res.parodies.filter(p => p.count > 0) })
      .catch(() => { if (!lifecycle.signal.aborted) parodyFacets.value = [] })
  } catch (cause) {
    if (!lifecycle.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!lifecycle.signal.aborted) loading.value = false
  }
}

watch(parodyFilter, async val => {
  if (!val) {
    parodyBooks.value = []
    return
  }
  const q = new URLSearchParams({ artist: authorName.value, parody: val, size: '100' })
  if (libraryId.value) q.append('libraryId', libraryId.value)
  if (unreadOnly.value) q.set('readStatus', 'UNREAD')
  try {
    const res = await listDoujinBooks(q, lifecycle.signal)
    if (!lifecycle.signal.aborted) parodyBooks.value = res.content
  } catch {
    if (!lifecycle.signal.aborted) parodyBooks.value = []
  }
})

async function fetchWorks(targetPage: number, append: boolean) {
  worksController?.abort()
  worksController = new AbortController()
  const { signal } = worksController
  loadingWorks.value = true

  const query = new URLSearchParams({
    name: authorName.value,
    page: String(targetPage),
    size: String(PAGE_SIZE),
  })
  if (libraryId.value) query.set('library_id', libraryId.value)
  if (unreadOnly.value) query.set('unread', 'true')

  try {
    if (view.value === 'series') {
      query.set('sort', order.value === 'recent' ? 'createdDate,desc' : 'metadata.titleSort,asc')
      const data = await listAuthorSeries(query, signal)
      if (signal.aborted) return
      seriesRows.value = append ? [...seriesRows.value, ...data.content] : data.content
      worksPage.value = targetPage
      worksTotalPages.value = data.totalPages
    } else {
      query.set('sort', order.value === 'recent' ? 'createdDate,desc' : 'metadata.title,asc')
      const data = await listAuthorBooks(query, signal)
      if (signal.aborted) return
      bookRows.value = append ? [...bookRows.value, ...data.content] : data.content
      worksPage.value = targetPage
      worksTotalPages.value = data.totalPages
    }
    await nextTick()
    setupObserver()
  } catch (cause) {
    if (!signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) loadingWorks.value = false
  }
}

function setupObserver() {
  observer?.disconnect()
  if (!sentinel.value || !hasMoreWorks.value) return
  observer = new IntersectionObserver(entries => {
    if (entries.some(entry => entry.isIntersecting) && !loadingWorks.value && hasMoreWorks.value) {
      void fetchWorks(worksPage.value + 1, true)
    }
  }, { rootMargin: '240px' })
  observer.observe(sentinel.value)
}

watch(sentinel, () => setupObserver())

async function splitAlias(alias: string) {
  actionError.value = ''
  actionMessage.value = ''
  try {
    await deleteCreatorAlias('author', alias)
    openAlias.value = ''
    await Promise.all([loadDetail(), fetchWorks(0, false), loadProfileAndCandidates()])
  } catch (cause) {
    actionError.value = describeApiError(cause)
  }
}

async function onMerged(newCanonical: string) {
  mergeOpen.value = false
  if (newCanonical !== authorName.value) {
    await router.replace({
      name: 'author',
      params: { name: newCanonical },
      query: libraryId.value ? { library: libraryId.value } : {},
    })
    return
  }
  await Promise.all([loadDetail(), fetchWorks(0, false), loadProfileAndCandidates()])
}

async function toggleReadlistPicker() {
  listOpen.value = !listOpen.value
  if (!listOpen.value) return
  actionError.value = ''
  actionMessage.value = ''
  try {
    const { content } = await listReadlists(new URLSearchParams({ unpaged: 'true' }), lifecycle.signal)
    availableLists.value = content.filter(list => !list.filtered)
    selectedList.value = availableLists.value[0]?.id ?? ''
  } catch (cause) {
    if (!lifecycle.signal.aborted) actionError.value = describeApiError(cause)
  }
}

async function addAllToReadlist() {
  if (!selectedList.value || listBusy.value) return
  listBusy.value = true
  actionError.value = ''
  actionMessage.value = ''
  try {
    const query = new URLSearchParams({ name: authorName.value, unpaged: 'true' })
    if (libraryId.value) query.set('library_id', libraryId.value)
    const [allBooks, targetList] = await Promise.all([
      listAuthorBooks(query, lifecycle.signal),
      getReadlist(selectedList.value, lifecycle.signal),
    ])
    if (targetList.filtered) {
      actionError.value = t('restrictedListEdit')
      return
    }
    const ids = allBooks.content.map(book => book.id)
    await appendBooksToReadlist(targetList, ids)
    listOpen.value = false
    actionMessage.value = t('creatorAddedToList', { count: ids.length })
  } catch (cause) {
    if (!lifecycle.signal.aborted) actionError.value = describeApiError(cause)
  } finally {
    listBusy.value = false
  }
}

watch([authorName, libraryId], () => {
  void loadDetail()
  void fetchWorks(0, false)
  void loadProfileAndCandidates()
}, { immediate: true })

watch(admin, () => {
  void loadProfileAndCandidates()
})

watch([view, order, unreadOnly], () => {
  void fetchWorks(0, false)
})
</script>

<template>
  <article class="creators-page">
    <nav class="cr-crumb">
      <RouterLink :to="libraryRoute(libraryId)">{{ t('libraries') }}</RouterLink>
      <i>/</i>
      <RouterLink :to="creatorsRoute('author', libraryId)">{{ t('creatorsAuthors') }}</RouterLink>
      <i>/</i>
      <span>{{ displayName }}</span>
    </nav>

    <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
    <p v-else-if="loading && !detail" class="fr-message" role="status">{{ t('loading') }}</p>

    <template v-if="detail">
      <section class="p-head">
        <div>
          <CreatorProfileHeader
            :name="detail.name"
            :profile="profile"
            :admin="admin"
            @edit="editOpen = true"
          >
            <span class="kicker">{{ t('creatorWriterKicker') }}</span>
            <h1>{{ detail.name }}</h1>

            <div v-if="detail.aliases.length" class="aka-row">
              <span class="lbl">{{ t('creatorsAlsoKnownAs') }}</span>
              <span
                v-for="alias in detail.aliases"
                :key="alias"
                class="alias"
                :class="{ open: openAlias === alias }"
                @click="admin && (openAlias = openAlias === alias ? '' : alias)"
              >
                <span>{{ alias }}</span>
                <button v-if="admin" type="button" class="split-btn" @click.stop="splitAlias(alias)">{{ t('creatorSplitAlias') }}</button>
              </span>
            </div>
          </CreatorProfileHeader>

          <ProfileCandidatesCard
            v-if="admin && !candidatesBound"
            kind="author"
            :name="detail.name"
            :candidates="candidates"
            @accepted="onCandidateAccepted"
            @rejected="onCandidateRejected"
          />

          <div class="stats">
            <div><b>{{ detail.booksCount }}</b>{{ t('creatorsBookUnit') }}</div>
            <div><b>{{ detail.seriesCount }}</b>{{ t('creatorSeriesCountLabel') }}</div>
            <div><b>{{ detail.readBooksCount }}</b>{{ t('creatorReadBooksLabel') }}</div>
            <div><b>{{ formatYearMonth(detail.latestDate) }}</b>{{ t('creatorLatestArrivalLabel') }}</div>
          </div>

          <div class="p-actions">
            <RouterLink
              v-if="detail.firstUnreadBookId && canStream(currentUser)"
              class="cr-btn primary"
              :to="bookRoute(detail.firstUnreadBookId, detail.firstUnreadBookPage ?? 1)"
            >{{ t('creatorStartUnread', { count: detail.unreadBooksCount }) }}</RouterLink>
            <button
              v-if="admin && detail.booksCount > 0"
              type="button"
              class="cr-btn ghost"
              :aria-expanded="listOpen"
              @click="toggleReadlistPicker"
            >{{ t('creatorAddAllToList') }}</button>
            <button
              v-if="admin"
              type="button"
              class="cr-btn ghost"
              @click="mergeOpen = true"
            >{{ t('creatorMergeAliases') }}</button>
            <button
              v-if="admin && !profile?.hasProfile"
              type="button"
              class="cr-btn ghost"
              @click="editOpen = true"
            >{{ t('creatorProfileEdit') }}</button>
          </div>

          <form v-if="listOpen" class="cr-readlist-picker" @submit.prevent="addAllToReadlist">
            <select v-model="selectedList" :aria-label="t('readingLists')">
              <option v-for="list in availableLists" :key="list.id" :value="list.id">{{ list.name }}</option>
            </select>
            <button type="submit" class="cr-btn primary" :disabled="!selectedList || listBusy">{{ t('save') }}</button>
          </form>

          <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
          <p v-if="actionMessage" class="fr-message" role="status">{{ actionMessage }}</p>
        </div>

        <div class="p-fan" aria-hidden="true">
          <span v-for="bookId in detail.coverBookIds.slice(0, 3)" :key="bookId" class="cr-cov">
            <CoverImage :src="bookThumbnail(bookId)" eager />
          </span>
        </div>
      </section>

      <section v-if="detail.circles.length" class="cr-sec">
        <header class="cr-sec-head">
          <h2>{{ t('creatorFrequentCircles') }}</h2>
          <span class="meta">{{ t('creatorFrequentCirclesHint') }}</span>
        </header>
        <div class="with">
          <template v-for="circle in detail.circles" :key="circle.name ?? '__none__'">
            <RouterLink v-if="circle.name" class="cr-chip" :to="circleRoute(circle.name, libraryId)">
              {{ circle.name }} <b>{{ circle.booksCount }}</b>
            </RouterLink>
            <span v-else class="cr-chip">{{ t('creatorsNoCircleChip') }} <b>{{ circle.booksCount }}</b></span>
          </template>
        </div>
      </section>

      <section class="cr-sec">
        <header class="cr-sec-head">
          <h2>{{ t('creatorWorksHeading') }}</h2>
          <span class="tools">
            <select v-if="parodyFacets.length" v-model="parodyFilter" class="dj-sel" aria-label="按原作筛选">
              <option value="">全部原作</option>
              <option v-for="p in parodyFacets" :key="p.value" :value="p.value">
                {{ p.nameZh || p.value }} ({{ p.count }})
              </option>
            </select>
            <span class="cr-seg">
              <button type="button" :aria-pressed="view === 'series'" @click="view = 'series'">{{ t('creatorViewSeries') }}</button>
              <button type="button" :aria-pressed="view === 'books'" @click="view = 'books'">{{ t('creatorViewBooks') }}</button>
            </span>
            <span class="cr-seg">
              <button type="button" :aria-pressed="order === 'recent'" @click="order = 'recent'">{{ t('creatorOrderRecent') }}</button>
              <button type="button" :aria-pressed="order === 'name'" @click="order = 'name'">{{ t('creatorOrderName') }}</button>
            </span>
            <span class="cr-seg">
              <button type="button" :aria-pressed="!unreadOnly" @click="unreadOnly = false">{{ t('creatorFilterAll') }}</button>
              <button type="button" :aria-pressed="unreadOnly" @click="unreadOnly = true">{{ t('creatorFilterUnread') }}</button>
            </span>
          </span>
        </header>

        <template v-if="parodyFilter">
          <p v-if="!parodyBooks.length" class="fr-message">{{ t('emptyBooks') }}</p>
          <div v-else class="works">
            <RouterLink v-for="book in parodyBooks" :key="book.id" class="work" :to="bookRoute(book.id)">
              <span class="cr-cov" :class="{ read: book.readStatus === 'READ' }">
                <CoverImage :src="bookThumbnail(book.id)" />
              </span>
              <span class="t">{{ book.title }}</span>
              <span class="m">{{ [book.event ? `(${book.event})` : '', `${book.pageCount}P`].filter(Boolean).join(' · ') }}</span>
            </RouterLink>
          </div>
        </template>

        <template v-else-if="view === 'series'">
          <p v-if="!loadingWorks && !seriesRows.length" class="fr-message">{{ t('emptyBooks') }}</p>
          <div v-else class="works">
            <RouterLink
              v-for="item in seriesRows"
              :key="item.id"
              class="work"
              :class="{ read: item.booksCount > 0 && item.booksUnreadCount === 0 }"
              :to="seriesRoute(item.id)"
            >
              <span class="cr-cov" :class="{ read: item.booksCount > 0 && item.booksUnreadCount === 0 }">
                <CoverImage :src="item.booksCount ? seriesThumbnail(item.id) : undefined" />
              </span>
              <span class="t">{{ seriesTitle(item, titles) }}</span>
              <span class="m">{{ [item.event ? `(${item.event})` : '', t('bookCount', { count: item.booksCount })].filter(Boolean).join(' · ') }}</span>
            </RouterLink>
          </div>
        </template>

        <template v-else>
          <p v-if="!loadingWorks && !bookRows.length" class="fr-message">{{ t('emptyBooks') }}</p>
          <div v-else class="wrows">
            <RouterLink v-for="book in bookRows" :key="book.id" class="wrow" :to="bookRoute(book.id)">
              <span class="cr-cov" :class="{ read: Boolean(book.readProgress?.completed) }">
                <CoverImage :src="readable(book) ? bookThumbnail(book.id) : undefined" :unread="!book.readProgress" />
              </span>
              <span>
                <b>{{ bookTitle(book, titles) }}</b>
                <span v-if="book.metadata.authors.length" class="from hide-s"> · {{ book.metadata.authors.map(a => a.name).join('、') }}</span>
              </span>
              <span class="meta hide-s">{{ book.publisher || t('creatorsNoCircleChip') }}</span>
              <span class="meta hide-s">{{ book.event ? `(${book.event})` : '—' }}</span>
              <span class="st" :class="{ ok: Boolean(book.readProgress?.completed) }">{{ book.readProgress?.completed ? t('read') : t('unread') }}</span>
            </RouterLink>
          </div>
        </template>

        <button
          v-if="hasMoreWorks"
          ref="sentinel"
          type="button"
          class="more-sentinel"
          :disabled="loadingWorks"
          @click="fetchWorks(worksPage + 1, true)"
        >{{ loadingWorks ? t('loading') : t('rankLoadMore') }}</button>
      </section>
    </template>

    <MergeAliasDialog
      v-if="mergeOpen && detail"
      kind="author"
      :name="detail.name"
      :library="libraryId"
      @close="mergeOpen = false"
      @merged="onMerged"
    />

    <EditProfileDialog
      v-if="editOpen && detail"
      kind="author"
      :name="detail.name"
      :profile="profile"
      @close="editOpen = false"
      @saved="onProfileSaved"
    />
  </article>
</template>

<style scoped src="../styles/creators.css"></style>
