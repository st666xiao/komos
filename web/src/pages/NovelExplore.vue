<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import {
  addNovelToShelf,
  listExploreBooks,
  listExploreKinds,
  listExploreSources,
  listNovelShelf,
  type NovelExploreBook,
  type NovelExploreKind,
  type NovelExploreSource,
} from '../api/novel'
import NovelCover from '../components/novel/NovelCover.vue'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import { parseExploreKindDisplay } from '../lib/novel'

const router = useRouter()

const sources = ref<NovelExploreSource[]>([])
const activeSourceId = ref('')
const kinds = ref<NovelExploreKind[]>([])
const activeKindIndex = ref(-1)
const activeUrl = ref('')
const kindValues = ref<Record<number, string>>({})
const toggleStates = ref<Record<number, boolean>>({})

const books = ref<NovelExploreBook[]>([])
const page = ref(1)
const hasMore = ref(false)

const loadingSources = ref(true)
const loadingKinds = ref(false)
const loadingBooks = ref(false)
const loadingMore = ref(false)
const openingBookUrl = ref('')
const errorMessage = ref('')

const shelfByBookUrl = ref<Map<string, string>>(new Map())

let sourcesController: AbortController | null = null
let kindsController: AbortController | null = null
let booksController: AbortController | null = null

const activeSource = computed(() =>
  sources.value.find(s => s.id === activeSourceId.value) ?? null,
)

const parsedKinds = computed(() =>
  kinds.value.map((raw, idx) => ({
    idx,
    raw,
    ...parseExploreKindDisplay(raw),
  })),
)

function sourceDotClass(source: NovelExploreSource): string {
  if (!source.enabled) return 'off'
  if (source.needsLogin && !source.loggedIn) return 'warn'
  if (source.lastTestStatus === 'failed') return 'bad'
  return ''
}

async function fetchBooks(url: string, targetPage: number, append: boolean) {
  if (!activeSourceId.value || !url) return
  booksController?.abort()
  const controller = new AbortController()
  booksController = controller

  if (append) {
    loadingMore.value = true
  } else {
    loadingBooks.value = true
  }
  errorMessage.value = ''

  try {
    const res = await listExploreBooks(activeSourceId.value, url, targetPage, controller.signal)
    if (controller.signal.aborted) return
    if (append) {
      books.value = [...books.value, ...res.items]
    } else {
      books.value = res.items
    }
    page.value = targetPage
    hasMore.value = res.items.length > 0
  } catch (error) {
    if (controller.signal.aborted) return
    errorMessage.value = describeApiError(error)
    if (!append) hasMore.value = false
  } finally {
    if (!controller.signal.aborted) {
      loadingBooks.value = false
      loadingMore.value = false
    }
  }
}

async function selectSource(sourceId: string) {
  if (!sourceId) return
  activeSourceId.value = sourceId
  kinds.value = []
  activeKindIndex.value = -1
  activeUrl.value = ''
  books.value = []
  page.value = 1
  hasMore.value = false
  errorMessage.value = ''

  kindsController?.abort()
  booksController?.abort()
  const controller = new AbortController()
  kindsController = controller
  loadingKinds.value = true

  try {
    const res = await listExploreKinds(sourceId, controller.signal)
    if (controller.signal.aborted) return
    kinds.value = res.kinds

    const initialValues: Record<number, string> = {}
    const initialToggles: Record<number, boolean> = {}
    let firstUrlIdx = -1

    res.kinds.forEach((kind, idx) => {
      const parsed = parseExploreKindDisplay(kind)
      if (parsed.kindType === 'select' || parsed.kindType === 'text') {
        initialValues[idx] = parsed.defaultValue
      }
      if (parsed.kindType === 'toggle') {
        initialToggles[idx] = false
      }
      if (firstUrlIdx < 0 && parsed.kindType === 'url' && kind.url) {
        firstUrlIdx = idx
      }
    })
    if (firstUrlIdx < 0) {
      firstUrlIdx = res.kinds.findIndex(k => Boolean(k.url))
    }

    kindValues.value = initialValues
    toggleStates.value = initialToggles

    if (firstUrlIdx >= 0) {
      const firstUrl = res.kinds[firstUrlIdx]?.url ?? ''
      activeKindIndex.value = firstUrlIdx
      activeUrl.value = firstUrl
      await fetchBooks(firstUrl, 1, false)
    }
  } catch (error) {
    if (controller.signal.aborted) return
    errorMessage.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      loadingKinds.value = false
    }
  }
}

function selectKindUrl(idx: number, kind: NovelExploreKind) {
  const url = kind.url ?? ''
  if (!url) return
  activeKindIndex.value = idx
  activeUrl.value = url
  void fetchBooks(url, 1, false)
}

function onSelectKind(idx: number, kind: NovelExploreKind, value: string) {
  kindValues.value = { ...kindValues.value, [idx]: value }
  const targetUrl = kind.url || activeUrl.value
  if (targetUrl) {
    void fetchBooks(targetUrl, 1, false)
  }
}

function onTextKind(idx: number, kind: NovelExploreKind, value: string) {
  kindValues.value = { ...kindValues.value, [idx]: value }
  const targetUrl = kind.url || activeUrl.value
  if (targetUrl) {
    void fetchBooks(targetUrl, 1, false)
  }
}

function onActionKind(idx: number, kind: NovelExploreKind, kindType: 'button' | 'toggle') {
  if (kindType === 'toggle') {
    toggleStates.value = { ...toggleStates.value, [idx]: !toggleStates.value[idx] }
  }
  const targetUrl = kind.url || activeUrl.value
  if (targetUrl) {
    void fetchBooks(targetUrl, 1, false)
  }
}

function loadMore() {
  if (loadingMore.value || !hasMore.value || !activeUrl.value) return
  void fetchBooks(activeUrl.value, page.value + 1, true)
}

async function openExploreBook(book: NovelExploreBook) {
  if (openingBookUrl.value) return
  const existingId = shelfByBookUrl.value.get(book.bookUrl)
  if (existingId) {
    await router.push(`/novel/books/${encodeURIComponent(existingId)}`)
    return
  }

  openingBookUrl.value = book.bookUrl
  errorMessage.value = ''
  try {
    const res = await addNovelToShelf({
      sourceId: activeSourceId.value,
      sourceUrl: book.origin || undefined,
      bookUrl: book.bookUrl,
      name: book.name,
      author: book.author,
      coverUrl: book.coverUrl ?? null,
      intro: book.intro ?? null,
    })
    const next = new Map(shelfByBookUrl.value)
    next.set(book.bookUrl, res.book.id)
    shelfByBookUrl.value = next
    await router.push(`/novel/books/${encodeURIComponent(res.book.id)}`)
  } catch (error) {
    errorMessage.value = describeApiError(error)
  } finally {
    openingBookUrl.value = ''
  }
}

onMounted(async () => {
  const controller = new AbortController()
  sourcesController = controller
  loadingSources.value = true
  try {
    const [sourcesRes, shelfRes] = await Promise.all([
      listExploreSources(controller.signal),
      listNovelShelf('recent', controller.signal).catch(() => null),
    ])
    if (controller.signal.aborted) return
    if (shelfRes) {
      const next = new Map<string, string>()
      for (const b of shelfRes.items) next.set(b.bookUrl, b.id)
      shelfByBookUrl.value = next
    }
    sources.value = sourcesRes.items
    const firstUsable = sourcesRes.items.find(s => s.enabled) ?? sourcesRes.items[0]
    if (firstUsable) {
      await selectSource(firstUsable.id)
    }
  } catch (error) {
    if (controller.signal.aborted) return
    errorMessage.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      loadingSources.value = false
    }
  }
})

onUnmounted(() => {
  sourcesController?.abort()
  kindsController?.abort()
  booksController?.abort()
})
</script>

<template>
  <div class="novel-scope">
    <NovelSubnav />

    <div class="novel-sec-head">
      <h2>发现</h2>
      <span class="meta">书源自带的分类和排行</span>
    </div>

    <p v-if="loadingSources" class="meta" role="status">正在加载可发现的书源…</p>
    <p v-else-if="sources.length === 0" class="novel-note">暂无开启了发现规则的书源。</p>

    <div v-else class="explore">
      <nav class="srclist" aria-label="发现书源">
        <button
          v-for="s in sources"
          :key="s.id"
          type="button"
          :class="{ on: s.id === activeSourceId }"
          @click="selectSource(s.id)"
        >
          <span class="dot" :class="sourceDotClass(s)"></span>
          <span>{{ s.name }}<template v-if="!s.enabled"> · 已停用</template></span>
        </button>
      </nav>

      <div>
        <div v-if="loadingKinds" class="meta" role="status">正在加载分类…</div>
        <div v-else-if="parsedKinds.length > 0" class="kinds">
          <template v-for="k in parsedKinds" :key="`${k.idx}-${k.label}`">
            <button
              v-if="k.kindType === 'url'"
              type="button"
              class="novel-chip"
              :class="{ on: k.idx === activeKindIndex }"
              @click="selectKindUrl(k.idx, k.raw)"
            >
              {{ k.label }}
            </button>

            <select
              v-else-if="k.kindType === 'select'"
              class="kind-select"
              :aria-label="k.label"
              :value="kindValues[k.idx] ?? k.defaultValue"
              @change="onSelectKind(k.idx, k.raw, ($event.target as HTMLSelectElement).value)"
            >
              <option v-for="opt in k.options" :key="opt" :value="opt">{{ opt }}</option>
            </select>

            <input
              v-else-if="k.kindType === 'text'"
              type="text"
              class="kind-input"
              :aria-label="k.label"
              :placeholder="k.label"
              :value="kindValues[k.idx] ?? k.defaultValue"
              @change="onTextKind(k.idx, k.raw, ($event.target as HTMLInputElement).value)"
            >

            <button
              v-else
              type="button"
              class="novel-chip"
              :class="{ on: k.kindType === 'toggle' && Boolean(toggleStates[k.idx]) }"
              :aria-pressed="k.kindType === 'toggle' ? Boolean(toggleStates[k.idx]) : undefined"
              @click="onActionKind(k.idx, k.raw, k.kindType)"
            >
              {{ k.label }}
            </button>
          </template>
        </div>

        <p v-if="errorMessage" class="novel-note" role="alert">{{ errorMessage }}</p>

        <p v-if="loadingBooks" class="meta" role="status">正在加载书目…</p>
        <p v-else-if="books.length === 0 && !errorMessage && activeUrl" class="novel-note">
          当前分类暂无书目。
        </p>

        <div v-else-if="books.length > 0" class="shelf">
          <a
            v-for="b in books"
            :key="b.bookUrl"
            href="#"
            class="bk"
            @click.prevent="openExploreBook(b)"
          >
            <NovelCover :title="b.name" :author="b.author" :cover-url="b.coverUrl" />
            <h3>{{ b.name }}</h3>
            <span class="meta">
              {{ activeSource?.name }}
              <template v-if="b.kind"> · {{ b.kind }}</template>
              <template v-else-if="b.lastChapter"> · {{ b.lastChapter }}</template>
            </span>
          </a>
        </div>

        <div v-if="hasMore" style="margin-top: 20px; text-align: center">
          <button type="button" class="novel-btn ghost" :disabled="loadingMore" @click="loadMore">
            {{ loadingMore ? '加载中…' : '加载更多' }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
