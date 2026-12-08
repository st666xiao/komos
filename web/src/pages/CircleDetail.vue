<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { bookThumbnail } from '../api/books'
import { describeApiError } from '../api/client'
import {
  deleteCreatorAlias,
  getCircleDetail,
  getCreatorProfile,
  getProfileCandidates,
  listCircleSeries,
  type CircleDetail,
  type CreatorProfile,
  type CreatorSeries,
  type ProfileCandidate,
} from '../api/creators'
import { displayTitles, type DisplayTitles } from '../api/ext'
import { getDoujinFacets, listDoujinBooks, type DoujinBookCard, type DoujinFacetItem } from '../api/doujin'
import { seriesThumbnail } from '../api/series'
import { canStream } from '../api/users'
import CoverImage from '../components/catalog/CoverImage.vue'
import CreatorProfileHeader from '../components/creators/CreatorProfileHeader.vue'
import EditProfileDialog from '../components/creators/EditProfileDialog.vue'
import MergeAliasDialog from '../components/creators/MergeAliasDialog.vue'
import ProfileCandidatesCard from '../components/creators/ProfileCandidatesCard.vue'
import { t } from '../i18n'
import {
  authorRoute,
  bookRoute,
  creatorsRoute,
  libraryRoute,
  seriesRoute,
  seriesTitle,
} from '../lib/catalog'
import { groupSeriesByEvent } from '../lib/creators'
import { currentUser } from '../router'

const route = useRoute()
const router = useRouter()
const circleName = computed(() => String(route.params.name ?? ''))
const libraryId = computed(() => typeof route.query.library === 'string' && route.query.library.trim() ? route.query.library.trim() : undefined)
const admin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

const detail = ref<CircleDetail>()
const titles = ref<DisplayTitles>({ books: {}, series: {} })
const seriesList = ref<CreatorSeries[]>([])
const order = ref<'recent' | 'name'>('recent')
const parodyFilter = ref('')
const parodyFacets = ref<DoujinFacetItem[]>([])
const parodyBooks = ref<DoujinBookCard[]>([])
const loading = ref(true)
const error = ref('')
const actionError = ref('')
const openAlias = ref('')
const mergeOpen = ref(false)
const editOpen = ref(false)
const profile = ref<CreatorProfile>()
const candidates = ref<ProfileCandidate[]>([])
const candidatesBound = ref(false)

const lifecycle = new AbortController()
let profileController: AbortController | undefined
onUnmounted(() => {
  lifecycle.abort()
  profileController?.abort()
})

void displayTitles(lifecycle.signal).then(data => {
  if (!lifecycle.signal.aborted) titles.value = data
}).catch(() => {})

const eventGroups = computed(() => groupSeriesByEvent(seriesList.value, order.value))
const displayName = computed(() => detail.value?.name || circleName.value)

async function loadProfileAndCandidates() {
  profileController?.abort()
  profileController = new AbortController()
  const { signal } = profileController
  const targetName = circleName.value
  try {
    const profPromise = getCreatorProfile('circle', targetName, signal)
    const candPromise = admin.value
      ? getProfileCandidates('circle', targetName, signal)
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

async function loadCircle() {
  loading.value = true
  error.value = ''
  parodyFilter.value = ''
  parodyBooks.value = []
  try {
    const query = new URLSearchParams({ name: circleName.value, unpaged: 'true', sort: 'createdDate,desc' })
    if (libraryId.value) query.set('library_id', libraryId.value)
    const [d, s] = await Promise.all([
      getCircleDetail(circleName.value, libraryId.value, lifecycle.signal),
      listCircleSeries(query, lifecycle.signal),
    ])
    if (lifecycle.signal.aborted) return
    detail.value = d
    seriesList.value = s.content
    const fq = new URLSearchParams({ group: circleName.value })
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
  const q = new URLSearchParams({ group: circleName.value, parody: val, size: '100' })
  if (libraryId.value) q.append('libraryId', libraryId.value)
  try {
    const res = await listDoujinBooks(q, lifecycle.signal)
    if (!lifecycle.signal.aborted) parodyBooks.value = res.content
  } catch {
    if (!lifecycle.signal.aborted) parodyBooks.value = []
  }
})

async function splitAlias(alias: string) {
  actionError.value = ''
  try {
    await deleteCreatorAlias('circle', alias)
    openAlias.value = ''
    await Promise.all([loadCircle(), loadProfileAndCandidates()])
  } catch (cause) {
    actionError.value = describeApiError(cause)
  }
}

async function onMerged(newCanonical: string) {
  mergeOpen.value = false
  if (newCanonical !== circleName.value) {
    await router.replace({
      name: 'circle',
      params: { name: newCanonical },
      query: libraryId.value ? { library: libraryId.value } : {},
    })
    return
  }
  await Promise.all([loadCircle(), loadProfileAndCandidates()])
}

watch([circleName, libraryId], () => {
  void loadCircle()
  void loadProfileAndCandidates()
}, { immediate: true })

watch(admin, () => {
  void loadProfileAndCandidates()
})
</script>

<template>
  <article class="creators-page">
    <nav class="cr-crumb">
      <RouterLink :to="libraryRoute(libraryId)">{{ t('libraries') }}</RouterLink>
      <i>/</i>
      <RouterLink :to="creatorsRoute('circle', libraryId)">{{ t('creatorsCircles') }}</RouterLink>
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
            <span class="kicker">{{ t('creatorCircleKicker') }}</span>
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
            kind="circle"
            :name="detail.name"
            :candidates="candidates"
            @accepted="onCandidateAccepted"
            @rejected="onCandidateRejected"
          />

          <div class="stats">
            <div><b>{{ detail.booksCount }}</b>{{ t('creatorsBookUnit') }}</div>
            <div><b>{{ detail.authorsCount }}</b>{{ t('creatorAuthorsCountLabel') }}</div>
            <div><b>{{ detail.readBooksCount }}</b>{{ t('creatorReadBooksLabel') }}</div>
            <div><b>{{ detail.latestEvent || '—' }}</b>{{ t('creatorLatestEventLabel') }}</div>
          </div>

          <div class="p-actions">
            <RouterLink
              v-if="detail.firstUnreadBookId && canStream(currentUser)"
              class="cr-btn primary"
              :to="bookRoute(detail.firstUnreadBookId, detail.firstUnreadBookPage ?? 1)"
            >{{ t('creatorStartUnread', { count: detail.unreadBooksCount }) }}</RouterLink>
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
          <p v-if="actionError" class="fr-message" role="alert">{{ actionError }}</p>
        </div>

        <div class="p-fan" aria-hidden="true">
          <span v-for="bookId in detail.coverBookIds.slice(0, 3)" :key="bookId" class="cr-cov">
            <CoverImage :src="bookThumbnail(bookId)" eager />
          </span>
        </div>
      </section>

      <section v-if="detail.members.length" class="cr-sec">
        <header class="cr-sec-head">
          <h2>{{ t('creatorCircleMembers') }}</h2>
          <span class="meta">{{ t('creatorCircleMembersHint') }}</span>
        </header>
        <div class="with">
          <RouterLink
            v-for="member in detail.members"
            :key="member.name"
            class="cr-chip"
            :to="authorRoute(member.name, libraryId)"
          >{{ member.name }} <b>{{ member.booksCount }}</b></RouterLink>
        </div>
      </section>

      <section class="cr-sec">
        <header class="cr-sec-head">
          <h2>{{ t('creatorByEventsHeading') }}</h2>
          <span class="tools">
            <select v-if="parodyFacets.length" v-model="parodyFilter" class="dj-sel" aria-label="按原作筛选">
              <option value="">全部原作</option>
              <option v-for="p in parodyFacets" :key="p.value" :value="p.value">
                {{ p.nameZh || p.value }} ({{ p.count }})
              </option>
            </select>
            <span class="cr-seg">
              <button type="button" :aria-pressed="order === 'recent'" @click="order = 'recent'">{{ t('creatorOrderRecent') }}</button>
              <button type="button" :aria-pressed="order === 'name'" @click="order = 'name'">{{ t('creatorOrderName') }}</button>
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
        <template v-else>
        <p v-if="!eventGroups.length" class="fr-message">{{ t('emptyBooks') }}</p>
        <div v-for="group in eventGroups" :key="group.event" class="event-group">
          <h3 class="event-heading">{{ group.event }} <span>· {{ group.items.length }} {{ t('creatorsSeriesUnit') }}</span></h3>
          <div class="works">
            <RouterLink
              v-for="item in group.items"
              :key="item.id"
              class="work"
              :class="{ read: item.booksCount > 0 && item.booksUnreadCount === 0 }"
              :to="seriesRoute(item.id)"
            >
              <span class="cr-cov" :class="{ read: item.booksCount > 0 && item.booksUnreadCount === 0 }">
                <CoverImage :src="item.booksCount ? seriesThumbnail(item.id) : undefined" />
              </span>
              <span class="t">{{ seriesTitle(item, titles) }}</span>
              <span class="m">{{ item.booksMetadata.authors.map(a => a.name).join('、') || '—' }}</span>
            </RouterLink>
          </div>
        </div>
        </template>
      </section>
    </template>

    <MergeAliasDialog
      v-if="mergeOpen && detail"
      kind="circle"
      :name="detail.name"
      :library="libraryId"
      @close="mergeOpen = false"
      @merged="onMerged"
    />

    <EditProfileDialog
      v-if="editOpen && detail"
      kind="circle"
      :name="detail.name"
      :profile="profile"
      @close="editOpen = false"
      @saved="onProfileSaved"
    />
  </article>
</template>

<style scoped src="../styles/creators.css"></style>
