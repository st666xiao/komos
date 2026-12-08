<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { bookThumbnail } from '../api/books'
import { describeApiError } from '../api/client'
import {
  getDoujinBrowseDetail,
  listDoujinBrowse,
  listRrLibraries,
  type DoujinBrowseDetail,
  type DoujinBrowseKind,
  type DoujinBrowseListItem,
  type RrLibrary,
} from '../api/doujin'
import { readPreferences, updatePreferences } from '../api/personal'
import CoverImage from '../components/catalog/CoverImage.vue'
import DoujinCard from '../components/doujin/DoujinCard.vue'
import { doujinBrowseDetailRoute, doujinBrowseRoute, libraryRoute } from '../lib/catalog'
import { applyPreferredTranslators, DOUJIN_PREF_KEYS, parsePreferredTranslatorsPref } from '../lib/doujin'

const route = useRoute()
const libraryId = computed(() => String(route.params.id ?? 'all'))
const kind = computed<DoujinBrowseKind>(() => (route.meta.doujinKind as DoujinBrowseKind) || 'parodies')
const itemName = computed(() => String(route.params.name ?? ''))

const kindMeta: Record<DoujinBrowseKind, { kicker: string; crumb: string; otherTitle: string }> = {
  parodies: { kicker: '原作 · parody', crumb: '原作', otherTitle: '其他原作' },
  events: { kicker: '展会 · event', crumb: '展会', otherTitle: '其他展会' },
  translators: { kicker: '汉化组 · translator', crumb: '汉化组', otherTitle: '其他汉化组' },
}

const libraries = ref<RrLibrary[]>([])
const detail = ref<DoujinBrowseDetail>()
const groupBy = ref<'event' | 'circle' | 'character'>('event')
const selectedEvent = ref('')
const selectedCharacter = ref('')
const otherKind = ref<DoujinBrowseKind>(kind.value)
const otherItems = ref<DoujinBrowseListItem[]>([])
const preferredTranslators = ref<string[]>([])
const globalBlockedEnabled = ref(true)
const prefBusy = ref(false)
const busy = ref(true)
const error = ref('')

const lifecycle = new AbortController()
let detailController: AbortController | undefined
let otherController: AbortController | undefined

onBeforeUnmount(() => {
  lifecycle.abort()
  detailController?.abort()
  otherController?.abort()
})

const currentLibrary = computed(() => libraries.value.find(lib => lib.id === libraryId.value))
const maxCharCount = computed(() => Math.max(1, ...(detail.value?.topCharacters.map(c => c.count) ?? [1])))
const isPreferred = computed(() =>
  preferredTranslators.value.some(item => item.toLowerCase() === itemName.value.toLowerCase()),
)

async function togglePreferred() {
  if (prefBusy.value) return
  prefBusy.value = true
  try {
    const next = isPreferred.value
      ? preferredTranslators.value.filter(item => item.toLowerCase() !== itemName.value.toLowerCase())
      : [itemName.value, ...preferredTranslators.value]
    await updatePreferences({ [DOUJIN_PREF_KEYS.preferredTranslators]: next })
    preferredTranslators.value = next
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    prefBusy.value = false
  }
}

async function loadDetail() {
  detailController?.abort()
  detailController = new AbortController()
  const { signal } = detailController
  busy.value = true
  error.value = ''
  const query = new URLSearchParams({ groupBy: groupBy.value })
  if (libraryId.value && libraryId.value !== 'all') query.append('libraryId', libraryId.value)
  if (selectedEvent.value) query.set('event', selectedEvent.value)
  if (selectedCharacter.value) query.set('character', selectedCharacter.value)
  if (!globalBlockedEnabled.value) query.set('ignoreBlocked', 'true')
  try {
    const res = await getDoujinBrowseDetail(kind.value, itemName.value, query, signal)
    if (!signal.aborted) detail.value = res
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) busy.value = false
  }
}

async function loadOthers() {
  otherController?.abort()
  otherController = new AbortController()
  const { signal } = otherController
  const query = new URLSearchParams({ sort: 'count', size: '6' })
  if (libraryId.value && libraryId.value !== 'all') query.append('libraryId', libraryId.value)
  if (!globalBlockedEnabled.value) query.set('ignoreBlocked', 'true')
  try {
    const res = await listDoujinBrowse(otherKind.value, query, signal)
    if (!signal.aborted) {
      otherItems.value = res.content.filter(it => !(otherKind.value === kind.value && it.name === itemName.value)).slice(0, 6)
    }
  } catch {
    // Ignore secondary list errors
  }
}

function toggleCharacter(value: string) {
  selectedCharacter.value = selectedCharacter.value === value ? '' : value
}

onMounted(async () => {
  const [libsRes, prefsRes] = await Promise.allSettled([
    listRrLibraries(lifecycle.signal),
    readPreferences(lifecycle.signal),
  ])
  if (lifecycle.signal.aborted) return
  if (libsRes.status === 'fulfilled') libraries.value = libsRes.value
  if (prefsRes.status === 'fulfilled') {
    preferredTranslators.value = parsePreferredTranslatorsPref(prefsRes.value[DOUJIN_PREF_KEYS.preferredTranslators])
    globalBlockedEnabled.value = prefsRes.value[DOUJIN_PREF_KEYS.blockedTagsEnabled] !== false
  }
  void loadDetail()
  void loadOthers()
})

watch([kind, itemName, libraryId], () => {
  selectedEvent.value = ''
  selectedCharacter.value = ''
  otherKind.value = kind.value
  groupBy.value = kind.value === 'events' ? 'circle' : 'event'
  void loadDetail()
  void loadOthers()
})

watch([groupBy, selectedEvent, selectedCharacter], () => {
  void loadDetail()
})

watch(otherKind, () => {
  void loadOthers()
})
</script>

<template>
  <article class="dj-page" data-testid="doujin-browse-detail">
    <nav class="dj-crumb">
      <RouterLink :to="libraryRoute()">书库</RouterLink>
      <template v-if="currentLibrary">
        <i>/</i>
        <RouterLink :to="libraryRoute(currentLibrary.id)">{{ currentLibrary.name }}</RouterLink>
      </template>
      <i>/</i>
      <RouterLink :to="doujinBrowseRoute(kind, libraryId)">{{ kindMeta[kind].crumb }}</RouterLink>
      <i>/</i>
      <span>{{ detail?.nameZh || itemName }}</span>
    </nav>

    <p v-if="error" class="meta" role="alert" style="margin-top: 12px">{{ error }}</p>
    <p v-else-if="busy && !detail" class="meta" role="status" style="margin-top: 12px">加载中…</p>

    <template v-if="detail">
      <section class="dj-par-head">
        <div>
          <span class="kicker">{{ kindMeta[kind].kicker }}</span>
          <h1>{{ detail.nameZh || detail.name }}</h1>
          <span class="meta">
            本库 {{ detail.bookCount }} 本 · {{ detail.circleCount }} 个社团<template v-if="detail.latestEvent"> · 最近 {{ detail.latestEvent }}</template>
          </span>

          <div v-if="kind === 'translators'" style="margin-top: 12px">
            <button
              type="button"
              class="dj-btn sm"
              :class="isPreferred ? 'primary' : 'ghost'"
              :aria-pressed="isPreferred"
              :disabled="prefBusy"
              @click="togglePreferred"
            >{{ isPreferred ? '已设为我偏好的汉化组' : '设为我偏好的汉化组' }}</button>
          </div>

          <div v-if="detail.events.length" class="dj-evline">
            <button
              type="button"
              class="dj-chip"
              :class="{ on: !selectedEvent }"
              @click="selectedEvent = ''"
            >全部</button>
            <button
              v-for="ev in detail.events"
              :key="ev.key || ev.value"
              type="button"
              class="dj-chip"
              :class="{ on: selectedEvent === ev.value }"
              @click="selectedEvent = selectedEvent === ev.value ? '' : ev.value"
            >{{ ev.value }} <b>{{ ev.count }}</b></button>
          </div>
        </div>

        <div v-if="detail.topCharacters.length" class="dj-bars">
          <span class="kicker">常见角色（点击筛选）</span>
          <button
            v-for="ch in detail.topCharacters.slice(0, 6)"
            :key="ch.value"
            type="button"
            class="dj-bar-row"
            :class="{ on: selectedCharacter === ch.value }"
            data-testid="doujin-char-bar"
            @click="toggleCharacter(ch.value)"
          >
            <span class="dj-bar-label">{{ ch.nameZh || ch.value }}</span>
            <span class="dj-bar-track">
              <i class="dj-bar-fill" :style="{ width: Math.round((ch.count / maxCharCount) * 100) + '%' }" />
            </span>
            <span>{{ ch.count }}</span>
          </button>
        </div>
      </section>

      <nav class="dj-tabs" aria-label="分段方式">
        <button type="button" :aria-pressed="groupBy === 'event'" @click="groupBy = 'event'">
          按展会<b>{{ detail.bookCount }}</b>
        </button>
        <button type="button" :aria-pressed="groupBy === 'circle'" @click="groupBy = 'circle'">
          按社团<b>{{ detail.circleCount }}</b>
        </button>
        <button type="button" :aria-pressed="groupBy === 'character'" @click="groupBy = 'character'">
          按角色
        </button>
      </nav>

      <div v-if="selectedCharacter || selectedEvent" class="dj-active">
        <button v-if="selectedEvent" type="button" class="dj-chip" @click="selectedEvent = ''">
          <span class="ns">展会</span>{{ selectedEvent }} <i>×</i>
        </button>
        <button v-if="selectedCharacter" type="button" class="dj-chip" @click="selectedCharacter = ''">
          <span class="ns">角色</span>{{ detail.topCharacters.find(c => c.value === selectedCharacter)?.nameZh || selectedCharacter }} <i>×</i>
        </button>
      </div>

      <p v-if="!busy && !detail.sections.length" class="meta" style="margin-top: 16px">当前条件下没有本子。</p>

      <section
        v-for="sec in detail.sections"
        :key="sec.key"
        class="dj-sec"
        data-testid="doujin-section"
      >
        <header class="dj-sec-head">
          <h2>{{ sec.label }}</h2>
          <span class="meta">{{ sec.bookCount }} 本</span>
        </header>
        <div class="dj-grid">
          <DoujinCard
            v-for="entry in applyPreferredTranslators(sec.books, preferredTranslators)"
            :key="entry.book.id"
            :book="entry.book"
            :preferred-match="entry.preferredMatch"
            :other-version-count="entry.otherVersionCount"
          />
        </div>
      </section>

      <section v-if="otherItems.length" class="dj-sec">
        <header class="dj-sec-head">
          <h2>{{ kindMeta[otherKind].otherTitle }}</h2>
          <span class="tools">
            <span class="dj-seg" role="group" aria-label="切换其他分类">
              <button type="button" :aria-pressed="otherKind === 'parodies'" @click="otherKind = 'parodies'">原作</button>
              <button type="button" :aria-pressed="otherKind === 'events'" @click="otherKind = 'events'">展会</button>
              <button type="button" :aria-pressed="otherKind === 'translators'" @click="otherKind = 'translators'">汉化组</button>
            </span>
          </span>
        </header>
        <div class="dj-ix-grid">
          <RouterLink
            v-for="item in otherItems"
            :key="item.name"
            class="dj-ix"
            :to="doujinBrowseDetailRoute(otherKind, item.name, libraryId)"
          >
            <span class="stack">
              <span v-for="cid in item.coverBookIds.slice(0, 2)" :key="cid" class="stack-cov">
                <CoverImage :src="bookThumbnail(cid)" />
              </span>
            </span>
            <span class="dj-ix-body">
              <b>{{ item.nameZh || item.label || item.name }}</b>
              <span class="meta">{{ item.bookCount }} 本<template v-if="item.latestEvent"> · 最近 {{ item.latestEvent }}</template></span>
              <span v-if="item.topCircles.length" class="ixtop">常见：{{ item.topCircles.slice(0, 3).join('、') }}</span>
            </span>
          </RouterLink>
        </div>
      </section>
    </template>
  </article>
</template>
