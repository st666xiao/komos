<script setup lang="ts">
import { computed, onUnmounted, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  loadSources, sourceCover, sourceListing, sourceRecent, sources, sourceSections,
  type RecentSourceProgress, type SourceItem,
} from '../api/plugins'
import SourceCover from '../components/source/SourceCover.vue'
import SourceLogin from '../components/source/SourceLogin.vue'
import SourceNotice from '../components/source/SourceNotice.vue'
import SourceSubnav from '../components/source/SourceSubnav.vue'
import { t } from '../i18n'
import { classifySourceResult, type SourceFailure } from '../lib/plugins'
import { sourceFailure, sourceItemLocation, sourceReadLocation } from '../lib/source-ui'
import { currentUser } from '../router'
import '../styles/admin.css'
import '../styles/sources.css'

const route = useRoute()
const router = useRouter()
const id = String(route.params.id)
const source = computed(() => sources.value.find(entry => entry.id === id))
const admin = computed(() => currentUser.value?.roles.includes('ADMIN') ?? false)
const query = computed(() => typeof route.query.q === 'string' ? route.query.q : '')
const input = ref(query.value)
const sections = shallowRef<Awaited<ReturnType<typeof sourceSections>>>([])
const recent = shallowRef<RecentSourceProgress[]>([])
const section = ref('')
const items = shallowRef<SourceItem[]>([])
const page = ref(0)
const more = ref(false)
const pending = ref(false)
const failure = shallowRef<SourceFailure | null>(null)
const login = ref(false)
const lifetime = new AbortController()
let request: AbortController | undefined

void sourceRecent(id, lifetime.signal).then(value => { recent.value = value }).catch(() => {})

async function fetchPage(target: number) {
  request?.abort()
  const next = new AbortController()
  request = next
  const { signal } = next
  const q = query.value
  pending.value = true
  failure.value = null
  if (target === 1) {
    items.value = []
    page.value = 0
    more.value = false
  }
  try {
    if (!q && !sections.value.length) {
      const loaded = await sourceSections(id, signal)
      if (signal.aborted) return
      sections.value = loaded
      section.value = loaded[0]?.id ?? ''
    }
    if (!q && !section.value) {
      failure.value = { kind: 'empty' }
      return
    }
    const result = await sourceListing(id, q ? { q } : { section: section.value }, target, signal)
    if (signal.aborted) return
    const distinct = new Map(items.value.map(item => [item.id, item]))
    for (const item of result.items) distinct.set(item.id, item)
    items.value = [...distinct.values()]
    failure.value = classifySourceResult({ status: 200, itemCount: items.value.length })
    page.value = target
    more.value = result.hasMore
  } catch (cause) {
    if (!signal.aborted) failure.value = sourceFailure(cause)
  } finally {
    if (!signal.aborted) pending.value = false
  }
}

watch(() => route.query.q, () => {
  if (route.name !== 'source-browse' || route.params.id !== id) return
  input.value = query.value
  void fetchPage(1)
}, { immediate: true })
onUnmounted(() => { request?.abort(); lifetime.abort() })

function chooseSection(value: string) {
  section.value = value
  void fetchPage(1)
}
function search() {
  const q = input.value.trim()
  if (q === query.value) void fetchPage(1)
  else void router.push({ name: 'source-browse', params: { id }, query: q ? { q } : {} })
}
function onLoginChanged() {
  login.value = false
  void loadSources(true).catch(() => {})
  void fetchPage(page.value + 1)
}
</script>

<template>
  <div v-if="source" class="source-room">
    <SourceSubnav />
    <header class="source-heading"><h1>{{ source.name }}</h1></header>
    <form class="source-search" @submit.prevent="search">
      <input v-model="input" :placeholder="t('sourceSearch', { name: source.name })"
        :aria-label="t('sourceSearch', { name: source.name })" type="search" maxlength="200">
      <button class="admin-btn primary" type="submit">{{ t('sourceSearchGo') }}</button>
    </form>
    <section v-if="!query && recent.length" class="source-block">
      <header><h2>{{ t('sourceKeepReading') }}</h2></header>
      <div class="source-grid">
        <RouterLink v-for="entry in recent" :key="entry.item" class="source-card" :to="sourceReadLocation(id, entry.item, entry.chapter, entry.page)">
          <SourceCover :title="entry.itemTitle" :cover="sourceCover(id, entry.item)" :percent="100 * entry.page / entry.pages" />
          <b>{{ entry.itemTitle }}</b>
          <small class="meta">{{ entry.chapterTitle }} · {{ t('sourcePagePosition', entry) }}</small>
        </RouterLink>
      </div>
    </section>
    <div v-if="!query && sections.length" class="source-chips">
      <button v-for="entry in sections" :key="entry.id" type="button" class="admin-chip"
        :aria-pressed="entry.id === section" @click="chooseSection(entry.id)">{{ entry.title }}</button>
    </div>
    <p v-if="query && page > 0" class="source-count meta">{{ t('sourceCount', { count: items.length }) }}</p>
    <div class="source-grid">
      <RouterLink v-for="item in items" :key="item.id" class="source-card" :to="sourceItemLocation(id, item.id)">
        <SourceCover :title="item.title" :cover="item.cover" :saved="admin && item.saved" />
        <b>{{ item.title }}</b><small v-if="item.subtitle" class="meta">{{ item.subtitle }}</small>
      </RouterLink>
    </div>
    <p v-if="pending" class="source-count meta" role="status">{{ t('sourceLoading') }}</p>
    <SourceNotice v-if="failure" :failure="failure" :query="query" :can-login="admin && source.loginFields.length > 0"
      @login="login = true" @retry="fetchPage(page + 1)" />
    <div v-if="more && !failure" class="source-more">
      <button type="button" class="admin-btn" :disabled="pending" @click="fetchPage(page + 1)">{{ t('sourceMore') }}</button>
    </div>
    <SourceLogin v-if="login && admin && source.loginFields.length" :id="id" :name="source.name" :fields="source.loginFields" :logged-in="source.loggedIn"
      @close="login = false" @changed="onLoginChanged" />
  </div>
</template>
