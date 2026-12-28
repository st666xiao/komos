<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { bookThumbnail } from '../api/books'
import { describeApiError } from '../api/client'
import {
  listDoujinBrowse,
  listRrLibraries,
  type DoujinBrowseKind,
  type DoujinBrowseListItem,
  type RrLibrary,
} from '../api/doujin'
import { readPreferences, updatePreferences } from '../api/personal'
import CoverImage from '../components/catalog/CoverImage.vue'
import TriageNav from '../components/triage/TriageNav.vue'
import { doujinBrowseDetailRoute, doujinBrowseRoute, libraryRoute } from '../lib/catalog'
import { DOUJIN_PREF_KEYS, parsePreferredTranslatorsPref } from '../lib/doujin'

const route = useRoute()
const libraryId = computed(() => String(route.params.id ?? 'all'))
const kind = computed<DoujinBrowseKind>(() => (route.meta.doujinKind as DoujinBrowseKind) || 'parodies')

const titlesMap: Record<DoujinBrowseKind, { title: string; subtitle: string; empty: string }> = {
  parodies: { title: '原作', subtitle: '按原作浏览同人本与相关社团', empty: '暂无原作记录。' },
  events: { title: '展会', subtitle: '按发售展会（Comiket / COMITIA / 例大祭等）浏览', empty: '暂无展会记录。' },
  translators: { title: '汉化组', subtitle: '列出各汉化组作品，可设「我偏好的汉化组」在多版本时优先显示', empty: '暂无汉化组记录。' },
}

const libraries = ref<RrLibrary[]>([])
const items = ref<DoujinBrowseListItem[]>([])
const totalElements = ref(0)
const totalPages = ref(0)
const page = ref(0)
type Sort = 'count' | 'name' | 'latest'
// 展会先看最近一届，其余先看本数最多的。
const firstSort = (value: DoujinBrowseKind): Sort => value === 'events' ? 'latest' : 'count'
const sort = ref<Sort>(firstSort(kind.value))
const search = ref('')
const busy = ref(true)
const error = ref('')
const preferredTranslators = ref<string[]>([])
const globalBlockedEnabled = ref(true)
const prefBusy = ref(false)
const prefStatus = ref('')

const lifecycle = new AbortController()
let loadController: AbortController | undefined

onBeforeUnmount(() => {
  lifecycle.abort()
  loadController?.abort()
})

const currentLibrary = computed(() => libraries.value.find(lib => lib.id === libraryId.value))
const preferredSet = computed(() => new Set(preferredTranslators.value.map(s => s.toLowerCase())))

function isPreferred(name: string) {
  return preferredSet.value.has(name.toLowerCase())
}

async function togglePreferred(name: string) {
  if (prefBusy.value) return
  prefBusy.value = true
  prefStatus.value = ''
  try {
    const exists = isPreferred(name)
    const next = exists
      ? preferredTranslators.value.filter(item => item.toLowerCase() !== name.toLowerCase())
      : [name, ...preferredTranslators.value]
    await updatePreferences({ [DOUJIN_PREF_KEYS.preferredTranslators]: next })
    preferredTranslators.value = next
    prefStatus.value = exists ? `已取消偏好汉化组「${name}」` : `已设「${name}」为偏好汉化组`
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    prefBusy.value = false
  }
}

async function load() {
  loadController?.abort()
  loadController = new AbortController()
  const { signal } = loadController
  busy.value = true
  error.value = ''
  const query = new URLSearchParams({
    sort: sort.value,
    page: String(page.value),
    size: '48',
  })
  if (libraryId.value && libraryId.value !== 'all') query.append('libraryId', libraryId.value)
  if (search.value.trim()) query.set('search', search.value.trim())
  if (!globalBlockedEnabled.value) query.set('ignoreBlocked', 'true')
  try {
    const res = await listDoujinBrowse(kind.value, query, signal)
    if (signal.aborted) return
    items.value = res.content
    totalElements.value = res.totalElements
    totalPages.value = res.totalPages
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) busy.value = false
  }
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
  void load()
})

watch(kind, value => {
  sort.value = firstSort(value)
  page.value = 0
})
watch([kind, libraryId, sort, page], () => {
  void load()
})

function onSearchSubmit() {
  page.value = 0
  void load()
}
</script>

<template>
  <article class="dj-page" data-testid="doujin-browse">
    <nav class="dj-crumb">
      <RouterLink :to="libraryRoute()">书库</RouterLink>
      <template v-if="currentLibrary">
        <i>/</i>
        <RouterLink :to="libraryRoute(currentLibrary.id)">{{ currentLibrary.name }}</RouterLink>
      </template>
      <i>/</i>
      <span>{{ titlesMap[kind].title }}</span>
    </nav>

    <header class="dj-head">
      <h1>{{ titlesMap[kind].title }}</h1>
      <span class="meta">{{ totalElements }} 项</span>
    </header>
    <p class="meta" style="margin-top: 4px">{{ titlesMap[kind].subtitle }}</p>

    <TriageNav :library="libraryId" :doujin="true" />

    <div class="dj-bar">
      <span class="dj-seg" role="group" aria-label="切换浏览维度">
        <RouterLink class="dj-chip" :class="{ on: kind === 'parodies' }" :to="doujinBrowseRoute('parodies', libraryId)">原作</RouterLink>
        <RouterLink class="dj-chip" :class="{ on: kind === 'events' }" :to="doujinBrowseRoute('events', libraryId)">展会</RouterLink>
        <RouterLink class="dj-chip" :class="{ on: kind === 'translators' }" :to="doujinBrowseRoute('translators', libraryId)">汉化组</RouterLink>
      </span>
      <form class="sp" @submit.prevent="onSearchSubmit">
        <input v-model="search" class="dj-sel" placeholder="筛选名称…" aria-label="筛选名称">
        <select v-model="sort" class="dj-sel" aria-label="排序">
          <option value="count">按本数</option>
          <option value="latest">按最新展会</option>
          <option value="name">按名称</option>
        </select>
        <button type="submit" class="dj-btn sm ghost">搜</button>
      </form>
    </div>

    <p v-if="prefStatus" class="meta" role="status" style="margin-top: 10px">{{ prefStatus }}</p>
    <p v-if="error" class="meta" role="alert" style="margin-top: 12px">{{ error }}</p>
    <p v-else-if="busy" class="meta" role="status" style="margin-top: 12px">加载中…</p>
    <p v-else-if="!items.length" class="meta" style="margin-top: 12px">{{ titlesMap[kind].empty }}</p>

    <div v-else class="dj-ix-grid">
      <div
        v-for="item in items"
        :key="item.name"
        class="dj-ix"
        data-testid="doujin-browse-item"
      >
        <RouterLink class="stack" :to="doujinBrowseDetailRoute(kind, item.name, libraryId)">
          <span v-for="cid in item.coverBookIds.slice(0, 2)" :key="cid" class="stack-cov">
            <CoverImage :src="bookThumbnail(cid)" />
          </span>
        </RouterLink>
        <div class="dj-ix-body">
          <RouterLink :to="doujinBrowseDetailRoute(kind, item.name, libraryId)">
            <b>{{ item.nameZh || item.label || item.name }}</b>
            <span class="meta">
              {{ item.bookCount }} 本<template v-if="item.latestEvent"> · 最近 {{ item.latestEvent }}</template>
            </span>
            <span v-if="item.topCircles.length" class="ixtop">常见：{{ item.topCircles.slice(0, 3).join('、') }}</span>
          </RouterLink>
          <div v-if="kind === 'translators'" class="dj-ix-actions">
            <button
              type="button"
              class="dj-btn sm"
              :class="isPreferred(item.name) ? 'primary' : 'ghost'"
              :aria-pressed="isPreferred(item.name)"
              :disabled="prefBusy"
              @click="togglePreferred(item.name)"
            >{{ isPreferred(item.name) ? '已偏好' : '设为偏好汉化组' }}</button>
          </div>
        </div>
      </div>
    </div>

    <nav v-if="!error && totalPages > 1" class="dj-paging" aria-label="分页">
      <button type="button" class="dj-btn sm ghost" :disabled="page === 0 || busy" @click="page = page - 1">上一页</button>
      <span class="meta">第 {{ page + 1 }} / {{ totalPages }} 页</span>
      <button type="button" class="dj-btn sm ghost" :disabled="page + 1 >= totalPages || busy" @click="page = page + 1">下一页</button>
    </nav>
  </article>
</template>
