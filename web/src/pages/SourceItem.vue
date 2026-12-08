<script setup lang="ts">
import { computed, onUnmounted, ref, shallowRef } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  loadSources, saveSourceChapters, sourceChapters, sourceDetail, sourceProgress, sources, writableLibraries,
  type SourceChapterEntry, type SourceDetail, type WritableLibrary,
} from '../api/plugins'
import SourceCover from '../components/source/SourceCover.vue'
import SourceLogin from '../components/source/SourceLogin.vue'
import SourceNotice from '../components/source/SourceNotice.vue'
import SourceSubnav from '../components/source/SourceSubnav.vue'
import { t } from '../i18n'
import { groupSourceChapters, type SourceFailure } from '../lib/plugins'
import { pluginRequestError, sourceFailure, sourceReadLocation } from '../lib/source-ui'
import { currentUser } from '../router'
import '../styles/admin.css'
import '../styles/sources.css'

const route = useRoute()
const router = useRouter()
const id = String(route.params.id)
const key = typeof route.query.key === 'string' ? route.query.key : ''
const source = computed(() => sources.value.find(entry => entry.id === id))
const admin = computed(() => currentUser.value?.roles.includes('ADMIN') ?? false)
const detail = shallowRef<SourceDetail>()
const chapters = shallowRef<SourceChapterEntry[]>([])
const order = ref<'newest' | 'oldest'>('newest')
const orders = ['newest', 'oldest'] as const
const grouped = computed(() => groupSourceChapters(chapters.value, order.value))
const progress = shallowRef<Awaited<ReturnType<typeof sourceProgress>>>()
const progressByChapter = computed(() => new Map(progress.value?.chapters.map(chapter => [chapter.chapter, chapter])))
const latest = computed(() => progress.value?.latest)
const saved = computed(() => chapters.value.filter(chapter => chapter.savedBookId).length)
const libraries = shallowRef<WritableLibrary[]>()
const library = ref('')
const selection = ref<string[]>()
const queued = ref(false)
const login = ref(false)
const libraryError = ref('')
const saveError = ref('')
const failure = shallowRef<SourceFailure | null>(null)
const lifetime = new AbortController()
const date = new Intl.DateTimeFormat('zh-CN', { month: '2-digit', day: '2-digit' })
function chapterDate(seconds: number | null) {
  return seconds !== null && Math.abs(seconds) <= 8.64e12 ? date.format(seconds * 1000) : ''
}
const original = computed(() => {
  if (!detail.value?.url) return
  try {
    const url = new URL(detail.value.url)
    if ((url.protocol === 'http:' || url.protocol === 'https:') && !url.username && !url.password) return url.href
  } catch {}
})

async function load() {
  failure.value = null
  if (!key) { failure.value = { kind: 'other' }; return }
  const { signal } = lifetime
  try {
    const [entry, list] = await Promise.all([sourceDetail(id, key, signal), sourceChapters(id, key, signal)])
    if (signal.aborted) return
    detail.value = entry
    chapters.value = list
  } catch (cause) {
    if (!signal.aborted) failure.value = sourceFailure(cause)
  }
}

async function loadLibraries() {
  libraryError.value = ''
  try {
    libraries.value = await writableLibraries(lifetime.signal)
    if (!libraries.value.some(entry => entry.id === library.value)) library.value = libraries.value[0]?.id ?? ''
  } catch (cause) {
    if (!lifetime.signal.aborted) libraryError.value = pluginRequestError(cause)
  }
}

if (key) {
  void sourceProgress(id, key, lifetime.signal).then(value => { progress.value = value }).catch(() => {})
  if (admin.value) void loadLibraries()
}
void load()
onUnmounted(() => lifetime.abort())

function onLoginChanged() {
  login.value = false
  void loadSources(true).catch(() => {})
  void load()
}
function toggleSelection() {
  selection.value = selection.value ? undefined : []
  saveError.value = ''
}
async function save() {
  if (queued.value || !selection.value?.length || !library.value || !admin.value) return
  queued.value = true
  saveError.value = ''
  try {
    await saveSourceChapters(id, library.value, key, selection.value)
    selection.value = undefined
    if (!lifetime.signal.aborted) await router.push({ name: 'source-saves' })
  } catch (cause) {
    if (!lifetime.signal.aborted) saveError.value = pluginRequestError(cause)
  } finally { queued.value = false }
}
</script>

<template>
  <div v-if="source" class="source-room">
    <SourceSubnav />
    <SourceNotice v-if="failure" :failure="failure" :can-login="admin && source.loginFields.length > 0"
      @login="login = true" @retry="load" />
    <template v-else-if="detail">
      <p class="source-count meta">
        {{ t('sources') }} /
        <RouterLink class="admin-link" :to="{ name: 'source-browse', params: { id } }">{{ source.name }}</RouterLink>
      </p>
      <header class="source-item-head">
        <SourceCover :title="detail.item.title" :cover="detail.item.cover" :saved="admin && detail.saved" />
        <div class="source-item-meta">
          <p class="kicker">{{ [detail.status, source.name].filter(Boolean).join(' · ') }}</p>
          <h1>{{ detail.item.title }}</h1>
          <p v-if="detail.authors.length" class="meta">{{ detail.authors.join('、') }}</p>
          <template v-if="latest">
            <div class="source-progress" role="progressbar" :aria-label="t('sourceKeepReading')"
              :aria-valuenow="latest.page" :aria-valuemax="latest.pages" aria-valuemin="0">
              <i :style="{ width: (100 * latest.page / latest.pages) + '%' }" />
            </div>
            <p class="meta">{{ latest.chapterTitle }} · {{ t('sourcePagePosition', latest) }}</p>
          </template>
          <div v-if="latest || original" class="source-actions">
            <RouterLink v-if="latest" class="admin-btn primary" :to="sourceReadLocation(id, key, latest.chapter, latest.page)">
              {{ t('sourceContinueChapter', { chapter: latest.chapterTitle }) }}
            </RouterLink>
            <a v-if="original" class="admin-btn" :href="original" target="_blank" rel="noopener noreferrer">{{ t('sourceOriginal') }}</a>
          </div>
        </div>
        <div v-if="detail.summary || detail.tags.length" class="source-item-intro">
          <p v-if="detail.summary">{{ detail.summary }}</p>
          <div v-if="detail.tags.length" class="source-tags"><span v-for="tag in detail.tags" :key="tag">{{ tag }}</span></div>
        </div>
      </header>
      <section class="source-block">
        <header>
          <h2>{{ t('sourceChapters') }}</h2>
          <div class="source-actions">
            <span class="meta">{{ t('sourceChapterCount', { count: chapters.length }) }}<template v-if="admin && saved"> · {{ t('sourceSavedCount', { count: saved }) }}</template></span>
            <div class="source-sort">
              <button v-for="value in orders" :key="value" type="button" :aria-pressed="order === value"
                @click="order = value">{{ t(value === 'newest' ? 'sourceNewFirst' : 'sourceOldFirst') }}</button>
            </div>
            <template v-if="admin && libraries">
              <button v-if="libraries.length" type="button" class="admin-btn small" :aria-pressed="!!selection" :disabled="queued || !chapters.length"
                @click="toggleSelection">{{ t('sourceChooseChapters') }}</button>
              <button v-else type="button" class="admin-btn small" disabled>{{ t('sourceNoWritable') }}</button>
            </template>
          </div>
        </header>
        <p v-if="libraryError" class="admin-error" role="alert">{{ libraryError }}
          <button type="button" class="admin-link" @click="loadLibraries">{{ t('sourceRetry') }}</button>
        </p>
        <template v-for="group in grouped" :key="group.label ?? undefined">
          <h3 v-if="group.label" class="source-volume">{{ group.label }}</h3>
          <ul class="source-chapters">
            <li v-for="chapter in group.chapters" :key="chapter.id"
              :class="{ read: progressByChapter.get(chapter.id)?.completed, current: latest?.chapter === chapter.id }">
              <input v-if="selection && admin" v-model="selection" type="checkbox" :value="chapter.id"
                :aria-label="t('sourceChapterSelect', { chapter: chapter.title })" :disabled="queued || !!chapter.savedBookId">
              <RouterLink :to="sourceReadLocation(id, key, chapter.id)">{{ chapter.title }}</RouterLink>
              <RouterLink v-if="admin && chapter.savedBookId" class="source-saved meta" :to="{ name: 'book', params: { id: chapter.savedBookId } }">{{ t('sourceAlreadySaved') }}</RouterLink>
              <time v-if="chapterDate(chapter.published)" class="meta">{{ chapterDate(chapter.published) }}</time>
            </li>
          </ul>
        </template>
      </section>
      <form v-if="selection && admin" class="source-savebar" @submit.prevent="save">
        <span>{{ t('sourceChosen', { count: selection.length }) }}</span>
        <label>{{ t('sourceLibrary') }}
          <select v-model="library" :disabled="queued">
            <option v-for="entry in libraries" :key="entry.id" :value="entry.id">{{ entry.name }}</option>
          </select>
        </label>
        <div class="source-actions">
          <button type="button" class="admin-btn small" :disabled="queued" @click="toggleSelection">{{ t('adminCancel') }}</button>
          <button type="submit" class="admin-btn small primary" :disabled="queued || !selection.length || !library">{{ t('sourceSave') }}</button>
        </div>
        <p v-if="saveError" class="admin-error" role="alert">{{ saveError }}</p>
      </form>
    </template>
    <p v-else class="source-count meta" role="status">{{ t('sourceLoading') }}</p>
    <SourceLogin v-if="login && admin && source.loginFields.length" :id="id" :name="source.name" :fields="source.loginFields" :logged-in="source.loggedIn"
      @close="login = false" @changed="onLoginChanged" />
  </div>
</template>
