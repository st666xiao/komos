<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import { bookThumbnail, listBooks, type Book } from '../api/books'
import { describeApiError } from '../api/client'
import { checkNovelShelfUpdates, listNovelShelf, type NovelBook } from '../api/novel'
import { subscribeEvents } from '../api/sse'
import NovelCover from '../components/novel/NovelCover.vue'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import NovelTxtImportDialog from '../components/novel/NovelTxtImportDialog.vue'
import { computeShelfProgress } from '../lib/novel'

type SortMode = 'recent' | 'updated' | 'title'

const sortOptions: Array<{ value: SortMode; label: string }> = [
  { value: 'recent', label: '最近读' },
  { value: 'updated', label: '有更新' },
  { value: 'title', label: '书名' },
]

const sort = ref<SortMode>('recent')
const novelBooks = ref<NovelBook[]>([])
const epubBooks = ref<Book[]>([])
const loading = ref(true)
const errorMessage = ref('')
const checkingUpdates = ref(false)
const updateNote = ref('')
const checkError = ref('')
const importOpen = ref(false)

let activeController: AbortController | null = null
let stopSse: (() => void) | null = null

const hero = computed(() => novelBooks.value[0] ?? null)
const heroCurChapter = computed(() => hero.value?.progress?.chapterIndex ?? 0)
const heroPct = computed(() => {
  if (!hero.value) return 0
  return computeShelfProgress(heroCurChapter.value, hero.value.totalChapters)
})

const totalUnreadNew = computed(() =>
  novelBooks.value.reduce((sum, book) => sum + (book.unreadNewChapters || 0), 0),
)
const updatedBooksCount = computed(() =>
  novelBooks.value.filter(book => book.unreadNewChapters > 0).length,
)
const allCardsCount = computed(() => novelBooks.value.length + epubBooks.value.length)

function bookProgressPct(book: NovelBook): number {
  if (!book.progress) return 0
  return computeShelfProgress(book.progress.chapterIndex, book.totalChapters)
}

function formatProgressLabel(book: NovelBook): string {
  const pct = bookProgressPct(book)
  if (pct === 0) return '没读'
  if (pct === 100) return '读完'
  return `${pct}%`
}

function epubTitle(book: Book): string {
  return book.metadata?.title || book.name
}

function epubAuthor(book: Book): string {
  return book.metadata?.authors?.map(a => a.name).filter(Boolean).join(' / ') || ''
}

function epubProgressPct(book: Book): number {
  if (!book.readProgress) return 0
  if (book.readProgress.completed) return 100
  const total = book.media?.pagesCount ?? 0
  if (!total) return 0
  return Math.max(0, Math.min(100, Math.round((book.readProgress.page / total) * 100)))
}

function epubProgressLabel(book: Book): string {
  const pct = epubProgressPct(book)
  if (pct === 0) return '没读'
  if (pct === 100) return '读完'
  return `${pct}%`
}

async function reloadShelf() {
  activeController?.abort()
  const controller = new AbortController()
  activeController = controller
  errorMessage.value = ''

  try {
    const [shelfRes, epubRes] = await Promise.all([
      listNovelShelf(sort.value, controller.signal),
      listBooks(new URLSearchParams({ size: '24', deleted: 'false' }), controller.signal).catch(() => null),
    ])
    if (controller.signal.aborted) return
    novelBooks.value = shelfRes.items
    if (epubRes?.content) {
      epubBooks.value = epubRes.content.filter(book => book.media?.mediaProfile === 'EPUB')
    }
  } catch (error) {
    if (controller.signal.aborted) return
    errorMessage.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      loading.value = false
    }
  }
}

async function selectSort(nextSort: SortMode) {
  if (sort.value === nextSort) return
  sort.value = nextSort
  await reloadShelf()
}

async function runCheckUpdates() {
  if (checkingUpdates.value) return
  checkingUpdates.value = true
  checkError.value = ''
  updateNote.value = ''
  try {
    const res = await checkNovelShelfUpdates()
    const totalNew = res.updatedBooks.reduce((sum, b) => sum + b.newChapters, 0)
    updateNote.value = res.updatedCount > 0
      ? `刚检查完更新：${res.updatedCount} 本书有新章节，共 ${totalNew} 章。`
      : '刚检查完更新：暂未发现新章节。'
    await reloadShelf()
  } catch (error) {
    checkError.value = describeApiError(error)
  } finally {
    checkingUpdates.value = false
  }
}

function onImported() {
  void reloadShelf()
}

onMounted(() => {
  void reloadShelf()
  stopSse = subscribeEvents({
    NovelBooksUpdated: () => void reloadShelf(),
  })
})

onUnmounted(() => {
  activeController?.abort()
  stopSse?.()
})
</script>

<template>
  <div class="novel-scope">
    <NovelSubnav :shelf-updates-count="totalUnreadNew" />

    <p v-if="errorMessage" class="novel-note" role="alert">{{ errorMessage }}</p>

    <section v-if="hero" class="hero">
      <RouterLink class="bk" :to="{ name: 'novel-book', params: { id: hero.id } }">
        <NovelCover :title="hero.title" :author="hero.author" :cover-url="hero.coverUrl" />
      </RouterLink>
      <div>
        <span class="kicker">
          接着读 · {{ hero.kind === 'local_txt' ? '本地 TXT' : `网络书源 · ${hero.sourceName}` }}
        </span>
        <h1>{{ hero.title }}</h1>
        <p class="lede">
          <template v-if="hero.progress?.chapterTitle">
            {{ hero.progress.chapterTitle }}（第 {{ heroCurChapter + 1 }} 章）
          </template>
          <template v-else>
            第 {{ heroCurChapter + 1 }} 章
          </template>
          · 读到 {{ heroPct }}% · 已缓存 {{ hero.cachedCount }} 章
        </p>
        <div class="prog"><i :style="{ width: `${heroPct}%` }"></i></div>
        <span class="meta">
          {{ heroCurChapter + 1 }} / {{ hero.totalChapters }} 章 · 来源有更新：+{{ hero.unreadNewChapters }}
        </span>
        <div class="actions">
          <RouterLink
            class="novel-btn primary"
            :to="{ name: 'novel-reader', params: { id: hero.id, chapter: hero.progress?.chapterIndex ?? 0 } }"
          >
            接着读第 {{ (hero.progress?.chapterIndex ?? 0) + 1 }} 章
          </RouterLink>
          <RouterLink class="novel-btn ghost" :to="{ name: 'novel-book', params: { id: hero.id } }">
            目录
          </RouterLink>
          <RouterLink class="novel-btn ghost" :to="{ name: 'novel-book', params: { id: hero.id }, hash: '#swap' }">
            换源
          </RouterLink>
        </div>
      </div>
    </section>

    <div class="upd">
      <span class="dot" :class="{ warn: Boolean(checkError) }"></span>
      <span v-if="checkError" role="alert">{{ checkError }}</span>
      <span v-else-if="updateNote">{{ updateNote }}</span>
      <span v-else-if="totalUnreadNew > 0">
        <b>{{ updatedBooksCount }} 本书有新章节</b>，共 {{ totalUnreadNew }} 章。
      </span>
      <span v-else>暂未发现新章节 · 每 6 小时检查一次 · 只查书架上的书</span>
      <span class="sp">
        <button type="button" class="novel-btn sm ghost" :disabled="checkingUpdates" @click="runCheckUpdates">
          {{ checkingUpdates ? '检查中…' : '现在检查' }}
        </button>
      </span>
    </div>

    <section class="novel-sec">
      <div class="novel-sec-head">
        <h2>书架</h2>
        <span class="meta">{{ allCardsCount }} 本</span>
        <span class="tools">
          <span class="novel-seg" role="group" aria-label="排序">
            <button
              v-for="opt in sortOptions"
              :key="opt.value"
              type="button"
              :aria-pressed="sort === opt.value"
              @click="selectSort(opt.value)"
            >
              {{ opt.label }}
            </button>
          </span>
          <button type="button" class="novel-btn sm ghost" @click="importOpen = true">
            ＋ 导入 TXT / EPUB
          </button>
        </span>
      </div>

      <p v-if="loading && allCardsCount === 0" class="meta" role="status">正在加载书架…</p>

      <div v-else-if="allCardsCount === 0" class="novel-note">
        书架还没有书。可以去 <RouterLink :to="{ name: 'novel-search' }">搜书</RouterLink>、
        <RouterLink :to="{ name: 'novel-explore' }">发现</RouterLink>，或点击右上角导入本地 TXT / EPUB。
      </div>

      <div v-else class="shelf">
        <RouterLink
          v-for="b in novelBooks"
          :key="b.id"
          class="bk"
          :to="`/novel/books/${b.id}`"
        >
          <span v-if="b.unreadNewChapters > 0" class="novel-badge">+{{ b.unreadNewChapters }}</span>
          <NovelCover :title="b.title" :author="b.author" :cover-url="b.coverUrl" />
          <h3>{{ b.title }}</h3>
          <span class="meta">{{ b.kind === 'local_txt' ? '本地 TXT' : b.sourceName }} · {{ formatProgressLabel(b) }}</span>
          <span class="bar"><i :style="{ width: `${bookProgressPct(b)}%` }"></i></span>
        </RouterLink>

        <RouterLink
          v-for="epub in epubBooks"
          :key="`epub-${epub.id}`"
          class="bk"
          :to="`/books/${epub.id}/read/epub`"
        >
          <NovelCover :title="epubTitle(epub)" :author="epubAuthor(epub)" :cover-url="bookThumbnail(epub.id)" />
          <h3>{{ epubTitle(epub) }}</h3>
          <span class="meta">本地 EPUB · {{ epubProgressLabel(epub) }}</span>
          <span class="bar"><i :style="{ width: `${epubProgressPct(epub)}%` }"></i></span>
        </RouterLink>
      </div>
    </section>

    <NovelTxtImportDialog
      :open="importOpen"
      @close="importOpen = false"
      @imported="onImported"
    />
  </div>
</template>
