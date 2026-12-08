<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import {
  addNovelToShelf,
  getNovelToc,
  listExploreSources,
  listNovelShelf,
  listNovelSources,
  openNovelSearchStream,
  stopNovelSearch,
  type NovelSearchHitSource,
  type NovelSearchResult,
  type NovelSearchStartEvent,
} from '../api/novel'
import NovelCover from '../components/novel/NovelCover.vue'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import { highlightKeyword } from '../lib/novel'
import { isExactSearchTitleMatch } from '../lib/novel-title-match'
import { currentUser } from '../router'

const route = useRoute()
const router = useRouter()

const isAdmin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

const queryInput = ref('')
const activeQuery = ref('')
const selectedGroup = ref('')
const groups = ref<string[]>([])
const exact = ref(false)
const byAuthor = ref(false)

const searching = ref(false)
const hasSearched = ref(false)
const stopped = ref(false)
const searchId = ref('')
const totalSources = ref(0)
const completedSources = ref(0)
const timedOutCount = ref(0)
const skippedNeedLogin = ref<NovelSearchStartEvent['skippedNeedLogin']>([])
const results = ref<NovelSearchResult[]>([])
const errorMessage = ref('')
const actionError = ref('')
const busyKey = ref('')

const shelfMap = ref<Map<string, string>>(new Map())

let closeStream: (() => void) | null = null
let metaController: AbortController | null = null
const seenSources = new Set<string>()

function shelfKey(sourceUrl: string | null | undefined, bookUrl: string): string {
  return `${sourceUrl ?? ''}\0${bookUrl}`
}

const filteredResults = computed(() => {
  if (!exact.value) return results.value
  const kw = activeQuery.value.trim()
  if (!kw) return results.value
  return results.value.filter(item => isExactSearchTitleMatch(kw, item.name))
})

const progressPct = computed(() => {
  if (totalSources.value <= 0) return searching.value ? 0 : 100
  return Math.max(0, Math.min(100, Math.round((completedSources.value / totalSources.value) * 100)))
})

function findBestSource(item: NovelSearchResult): NovelSearchHitSource | null {
  return item.sources.find(s => s.sourceId === item.bestSourceId) ?? item.sources[0] ?? null
}

function findShelfBookId(item: NovelSearchResult): string | null {
  const best = findBestSource(item)
  if (best) {
    const direct = shelfMap.value.get(shelfKey(best.sourceUrl, best.bookUrl))
    if (direct) return direct
  }
  for (const s of item.sources) {
    const hit = shelfMap.value.get(shelfKey(s.sourceUrl, s.bookUrl))
    if (hit) return hit
  }
  return null
}

function upsertResult(incoming: NovelSearchResult) {
  const idx = results.value.findIndex(r => r.mergeKey === incoming.mergeKey)
  if (idx < 0) {
    results.value.push(incoming)
  } else {
    results.value.splice(idx, 1, incoming)
  }
}

function cleanupStream() {
  closeStream?.()
  closeStream = null
}

function startSearch(keyword: string) {
  const q = keyword.trim()
  if (!q) return

  cleanupStream()
  seenSources.clear()
  activeQuery.value = q
  hasSearched.value = true
  searching.value = true
  stopped.value = false
  searchId.value = ''
  totalSources.value = 0
  completedSources.value = 0
  timedOutCount.value = 0
  skippedNeedLogin.value = []
  results.value = []
  errorMessage.value = ''
  actionError.value = ''

  closeStream = openNovelSearchStream(
    {
      q,
      group: selectedGroup.value || undefined,
      exact: exact.value,
      byAuthor: byAuthor.value,
    },
    {
      onStart(ev) {
        searchId.value = ev.searchId
        totalSources.value = ev.totalSources
        skippedNeedLogin.value = ev.skippedNeedLogin
      },
      onResult(ev) {
        for (const s of ev.sources) seenSources.add(s.sourceId)
        if (totalSources.value > 0) {
          completedSources.value = Math.min(totalSources.value, seenSources.size)
        }
        upsertResult(ev)
      },
      onSourceError(ev) {
        seenSources.add(ev.sourceId)
        if (totalSources.value > 0) {
          completedSources.value = Math.min(totalSources.value, seenSources.size)
        }
        if (ev.timeout) timedOutCount.value += 1
      },
      onDone(ev) {
        completedSources.value = ev.completedSources
        stopped.value = ev.stopped
        searching.value = false
        closeStream = null
      },
      onStreamError() {
        searching.value = false
        closeStream = null
        if (!stopped.value) {
          errorMessage.value = '搜索连接中断，请重试。'
        }
      },
    },
  )
}

async function onSubmit() {
  const q = queryInput.value.trim()
  if (!q) return
  if (route.query.q !== q) {
    await router.replace({ name: 'novel-search', query: { q } })
  }
  startSearch(q)
}

async function handleStop() {
  const currentId = searchId.value
  stopped.value = true
  searching.value = false
  cleanupStream()
  if (currentId) {
    try {
      await stopNovelSearch(currentId)
    } catch {
      // ignore stop race if search already completed
    }
  }
}

async function ensureBookOnShelf(item: NovelSearchResult): Promise<string | null> {
  const existingId = findShelfBookId(item)
  if (existingId) return existingId

  const source = findBestSource(item)
  if (!source) return null

  const res = await addNovelToShelf({
    sourceId: source.sourceId,
    sourceUrl: source.sourceUrl,
    bookUrl: source.bookUrl,
    name: item.name,
    author: item.author,
    coverUrl: item.coverUrl,
    intro: item.intro,
  })
  const nextMap = new Map(shelfMap.value)
  nextMap.set(shelfKey(source.sourceUrl, source.bookUrl), res.book.id)
  if (res.book.sourceUrl) {
    nextMap.set(shelfKey(res.book.sourceUrl, res.book.bookUrl), res.book.id)
  }
  shelfMap.value = nextMap
  return res.book.id
}

async function addToShelf(item: NovelSearchResult) {
  if (busyKey.value) return
  busyKey.value = item.mergeKey
  actionError.value = ''
  try {
    await ensureBookOnShelf(item)
  } catch (error) {
    actionError.value = describeApiError(error)
  } finally {
    busyKey.value = ''
  }
}

async function readFirstChapter(item: NovelSearchResult) {
  if (busyKey.value) return
  busyKey.value = item.mergeKey
  actionError.value = ''
  try {
    const bookId = await ensureBookOnShelf(item)
    if (!bookId) return
    let firstChapter = 0
    try {
      const toc = await getNovelToc(bookId)
      const firstReadable = toc.items.find(ch => !ch.isVolume)
      if (firstReadable) firstChapter = firstReadable.index
    } catch {
      // fall back to chapter 0 if toc preload fails
    }
    await router.push({
      name: 'novel-reader',
      params: { id: bookId, chapter: firstChapter },
    })
  } catch (error) {
    actionError.value = describeApiError(error)
  } finally {
    busyKey.value = ''
  }
}

async function loadInitialMeta() {
  metaController?.abort()
  const controller = new AbortController()
  metaController = controller

  try {
    const shelfPromise = listNovelShelf('recent', controller.signal).then(res => {
      const next = new Map<string, string>()
      for (const b of res.items) {
        next.set(shelfKey(b.sourceUrl, b.bookUrl), b.id)
      }
      shelfMap.value = next
    }).catch(() => undefined)

    const groupsPromise = isAdmin.value
      ? listNovelSources({ status: 'all' }, controller.signal).then(res => {
          groups.value = res.groups.filter(Boolean)
        }).catch(() => undefined)
      : listExploreSources(controller.signal).then(res => {
          const uniq = new Set<string>()
          for (const item of res.items) {
            if (item.group) uniq.add(item.group)
          }
          groups.value = Array.from(uniq)
        }).catch(() => undefined)

    await Promise.all([shelfPromise, groupsPromise])
  } catch {
    // non-fatal metadata preload
  }
}

watch([selectedGroup, byAuthor], () => {
  if (hasSearched.value && activeQuery.value) {
    startSearch(activeQuery.value)
  }
})

watch(
  () => route.query.q,
  qParam => {
    const q = typeof qParam === 'string' ? qParam.trim() : ''
    if (q && q !== activeQuery.value) {
      queryInput.value = q
      startSearch(q)
    }
  },
)

onMounted(() => {
  void loadInitialMeta()
  const q = typeof route.query.q === 'string' ? route.query.q.trim() : ''
  if (q) {
    queryInput.value = q
    startSearch(q)
  }
})

onUnmounted(() => {
  cleanupStream()
  metaController?.abort()
})
</script>

<template>
  <div class="novel-scope">
    <NovelSubnav />

    <form class="sbar" @submit.prevent="onSubmit">
      <input
        v-model="queryInput"
        type="search"
        placeholder="搜书名或作者…"
        aria-label="搜书关键词"
      >
      <button type="submit" class="novel-btn primary">搜</button>
    </form>

    <div v-if="hasSearched" class="sprog">
      <span v-if="searching">
        正在搜 <b>{{ completedSources }} / {{ totalSources }}</b> 个书源
      </span>
      <span v-else-if="stopped">
        已停止（完成 {{ completedSources }} / {{ totalSources }} 个书源）
      </span>
      <span v-else>
        搜书完成（{{ completedSources }} / {{ totalSources }} 个书源）
      </span>
      <span class="track"><i :style="{ width: `${progressPct}%` }"></i></span>
      <span class="meta">
        已找到 {{ filteredResults.length }} 本<template v-if="timedOutCount > 0"> · {{ timedOutCount }} 个书源超时</template>
      </span>
      <button v-if="searching" type="button" class="novel-btn sm ghost" @click="handleStop">停止</button>
    </div>

    <div class="filters" style="display: flex; gap: 8px; margin: 12px 0 6px; flex-wrap: wrap; align-items: center">
      <select v-model="selectedGroup" class="kind-select" aria-label="按分组筛选">
        <option value="">分组：全部</option>
        <option v-for="g in groups" :key="g" :value="g">{{ g }}</option>
      </select>

      <button
        type="button"
        class="novel-chip"
        :class="{ on: exact }"
        :aria-pressed="exact"
        @click="exact = !exact"
      >
        只看书名完全一样
      </button>

      <button
        type="button"
        class="novel-chip"
        :class="{ on: byAuthor }"
        :aria-pressed="byAuthor"
        @click="byAuthor = !byAuthor"
      >
        按作者
      </button>
    </div>

    <p v-if="errorMessage" class="novel-note" role="alert">{{ errorMessage }}</p>
    <p v-if="actionError" class="novel-note" role="alert">{{ actionError }}</p>

    <div v-if="skippedNeedLogin.length > 0" class="novel-note">
      已跳过 {{ skippedNeedLogin.length }} 个需要登录的书源：{{ skippedNeedLogin.map(s => s.name).join('、') }}
      <template v-if="isAdmin">
        · <RouterLink :to="{ name: 'novel-sources' }">去书源页登录</RouterLink>
      </template>
    </div>

    <div v-if="hasSearched && !searching && filteredResults.length === 0 && !errorMessage" class="novel-note">
      没有找到匹配的小说。可以换个关键词，或取消「只看书名完全一样」再看看。
    </div>

    <div v-for="item in filteredResults" :key="item.mergeKey" class="res">
      <NovelCover :title="item.name" :author="item.author" :cover-url="item.coverUrl" compact />

      <div>
        <h3>
          <template v-for="(part, idx) in highlightKeyword(item.name, activeQuery)" :key="idx">
            <em v-if="part.match">{{ part.text }}</em>
            <template v-else>{{ part.text }}</template>
          </template>
        </h3>
        <div class="by">
          {{ item.author || '未知作者' }}
          <template v-if="item.kind"> · {{ item.kind }}</template>
          <template v-if="item.wordCount"> · {{ item.wordCount }}</template>
        </div>
        <p v-if="item.intro">{{ item.intro }}</p>

        <div class="go">
          <button
            v-if="findShelfBookId(item)"
            type="button"
            class="novel-btn sm ghost"
            @click="router.push({ name: 'novel-book', params: { id: findShelfBookId(item)! } })"
          >
            已在书架
          </button>
          <button
            v-else
            type="button"
            class="novel-btn sm primary"
            :disabled="busyKey === item.mergeKey"
            @click="addToShelf(item)"
          >
            {{ busyKey === item.mergeKey ? '加入中…' : '加入书架' }}
          </button>
          <button
            type="button"
            class="novel-btn sm ghost"
            :disabled="busyKey === item.mergeKey"
            @click="readFirstChapter(item)"
          >
            先读第一章
          </button>
        </div>
      </div>

      <div class="srcs">
        <div v-for="s in item.sources" :key="`${s.sourceId}-${s.bookUrl}`" class="row">
          <span class="dot"></span>
          <span>
            {{ s.sourceName }}
            <span v-if="s.sourceId === item.bestSourceId" class="novel-tag ok">默认</span>
          </span>
          <span class="ms">
            {{ s.lastChapter ? `${s.lastChapter} · ` : '' }}{{ s.elapsedMs }} ms
          </span>
        </div>
        <span class="meta">{{ item.sources.length }} 个书源有</span>
      </div>
    </div>
  </div>
</template>
