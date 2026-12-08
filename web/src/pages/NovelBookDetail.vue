<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import {
  getNovelBook,
  getNovelCacheAheadStatus,
  getNovelToc,
  novelExportTxtUrl,
  removeNovelFromShelf,
  startNovelCacheAhead,
  swapNovelSource,
  type NovelBook,
  type NovelCacheAheadStatus,
  type NovelSwapCandidate,
  type NovelTocItem,
} from '../api/novel'
import NovelCover from '../components/novel/NovelCover.vue'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import { buildTocSegments, findSegmentForChapter, parseChapterCountHint } from '../lib/novel'
import { formatLooseTitleSuffix, formatSwapCheckSuffix, formatSwapError } from '../lib/novel-swap-check'
import { useNovelSwapCheck, useNovelSwapStream } from '../lib/use-novel-swap-check'

type TocRenderEntry =
  | { type: 'vol'; key: string; title: string }
  | { type: 'chapter'; key: string; item: NovelTocItem }

const route = useRoute()
const router = useRouter()

const bookId = computed(() => String(route.params.id ?? ''))
const book = ref<NovelBook | null>(null)
const tocItems = ref<NovelTocItem[]>([])
const tocTotalChapters = ref(0)
const tocCurrentIndex = ref<number | null>(null)
const order = ref<'asc' | 'desc'>('asc')
const activeSegment = ref(0)

const loadingBook = ref(true)
const loadingToc = ref(false)
const swappingSourceUrl = ref('')
const cachingAhead = ref(false)
const cacheStatus = ref<NovelCacheAheadStatus | null>(null)
const confirmRemove = ref(false)
const removing = ref(false)
const errorMessage = ref('')
const actionError = ref('')

const tocRef = ref<HTMLDivElement | null>(null)
const swapCheck = useNovelSwapCheck()
const swapStream = useNovelSwapStream(swapCheck, {
  isSwapping: () => Boolean(swappingSourceUrl.value),
  onError: msg => {
    actionError.value = msg
  },
})
const candidates = swapStream.candidates
const loadingCandidates = swapStream.loading
const orderedCandidates = swapStream.orderedCandidates

let unmounted = false
let pageController: AbortController | null = null
let tocController: AbortController | null = null
let cachePollTimer: ReturnType<typeof setTimeout> | null = null

const segments = computed(() => buildTocSegments(tocItems.value, 'asc', 150))

const currentSegmentItems = computed(() => segments.value[activeSegment.value]?.items ?? [])

const renderedTocEntries = computed<TocRenderEntry[]>(() => {
  const entries: TocRenderEntry[] = []
  let lastVol: string | null = null
  for (const ch of currentSegmentItems.value) {
    if (ch.isVolume) {
      const volTitle = ch.title || ch.volumeName || ''
      if (volTitle) {
        entries.push({ type: 'vol', key: `vol-${ch.index}`, title: volTitle })
        lastVol = ch.volumeName ?? volTitle
      }
      continue
    }
    if (ch.volumeName && ch.volumeName !== lastVol) {
      entries.push({ type: 'vol', key: `vol-hdr-${ch.index}-${ch.volumeName}`, title: ch.volumeName })
      lastVol = ch.volumeName
    }
    entries.push({ type: 'chapter', key: `ch-${ch.index}`, item: ch })
  }
  return entries
})

const firstReadableChapterIndex = computed(() => {
  const first = tocItems.value.find(ch => !ch.isVolume)
  return first ? first.index : 0
})

const primaryReadChapterIndex = computed(() => {
  if (book.value?.progress) return book.value.progress.chapterIndex
  return firstReadableChapterIndex.value
})

const cacheAheadLabel = computed(() => {
  if (!cachingAhead.value) return '缓存后面 50 章'
  if (cacheStatus.value && cacheStatus.value.total > 0) {
    return `缓存中 ${cacheStatus.value.completed}/${cacheStatus.value.total}…`
  }
  return '正在缓存…'
})

function formatElapsed(ms?: number): string {
  if (ms === undefined || ms === null) return '—'
  return ms >= 1000 ? `${(ms / 1000).toFixed(1)} s` : `${ms} ms`
}

function candidateShortCount(candidate: NovelSwapCandidate): number | null {
  const curCount = parseChapterCountHint(book.value?.latestChapterTitle) ?? (book.value?.totalChapters || null)
  const candCount = parseChapterCountHint(candidate.latestChapter)
  if (!curCount || !candCount || candCount >= curCount) return null
  return curCount - candCount
}

function candidateDotClass(candidate: NovelSwapCandidate): string {
  if (candidate.needsLogin && !candidate.loggedIn) return 'bad'
  const verdict = swapCheck.checks.value.get(candidate.sourceUrl)?.verdict
  if (verdict === 'mismatch') return 'bad'
  if (verdict === 'warn' || candidateShortCount(candidate) !== null || candidate.authorMatched === false) return 'warn'
  return ''
}

function candidateSubtitle(candidate: NovelSwapCandidate): string {
  if (candidate.needsLogin && !candidate.loggedIn) {
    return '要登录 · 去书源页登录'
  }
  const parts: string[] = []
  if (candidate.latestChapter) {
    parts.push(`最新：${candidate.latestChapter}`)
  }
  const shortBy = candidateShortCount(candidate)
  if (shortBy !== null) {
    parts.push(`少 ${shortBy} 章`)
  }
  if (candidate.authorMatched === false && !candidate.isCurrent) {
    parts.push('作者未核对')
  }
  if (candidate.isCurrent) {
    parts.push('当前使用')
  } else {
    const checkSuffix = formatSwapCheckSuffix(
      swapCheck.checks.value.get(candidate.sourceUrl),
      swapCheck.checkingUrls.value.has(candidate.sourceUrl),
    )
    if (checkSuffix) {
      parts.push(checkSuffix)
    }
  }
  const looseSuffix = formatLooseTitleSuffix(candidate)
  if (looseSuffix) {
    parts.push(looseSuffix)
  }
  return parts.join(' · ') || '可用'
}

async function loadToc(targetOrder: 'asc' | 'desc' = order.value) {
  if (!bookId.value) return
  tocController?.abort()
  const controller = new AbortController()
  tocController = controller
  loadingToc.value = true
  try {
    const res = await getNovelToc(bookId.value, { order: targetOrder }, controller.signal)
    if (controller.signal.aborted) return
    tocItems.value = res.items
    tocTotalChapters.value = res.totalChapters
    tocCurrentIndex.value = res.currentChapterIndex
    activeSegment.value = 0
  } catch (error) {
    if (controller.signal.aborted) return
    actionError.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      loadingToc.value = false
    }
  }
}

function loadCandidates() {
  if (!bookId.value || book.value?.kind === 'local_txt') {
    swapStream.stop()
    swapStream.candidates.value = []
    return
  }
  actionError.value = ''
  swapStream.start(bookId.value)
}

function onSwapListFocusOut(event: FocusEvent) {
  const cur = event.currentTarget as HTMLElement | null
  const related = event.relatedTarget as Node | null
  if (!cur || !related || !cur.contains(related)) {
    swapStream.setListFocused(false)
  }
}

async function loadPage() {
  if (!bookId.value) return
  pageController?.abort()
  swapStream.stop()
  const controller = new AbortController()
  pageController = controller
  loadingBook.value = true
  errorMessage.value = ''
  actionError.value = ''
  confirmRemove.value = false

  try {
    const bookRes = await getNovelBook(bookId.value, controller.signal)
    if (controller.signal.aborted) return
    book.value = bookRes.book
    tocTotalChapters.value = bookRes.book.totalChapters

    if (bookRes.book.kind === 'network') {
      loadCandidates()
    } else {
      swapStream.stop()
      swapStream.candidates.value = []
    }
    await loadToc(order.value)
  } catch (error) {
    if (controller.signal.aborted) return
    errorMessage.value = describeApiError(error)
  } finally {
    if (!controller.signal.aborted) {
      loadingBook.value = false
    }
  }
}

async function setOrder(nextOrder: 'asc' | 'desc') {
  if (order.value === nextOrder) return
  order.value = nextOrder
  await loadToc(nextOrder)
}

async function jumpToCurrent() {
  const target = book.value?.progress?.chapterIndex ?? tocCurrentIndex.value ?? firstReadableChapterIndex.value
  activeSegment.value = findSegmentForChapter(segments.value, target)
  await nextTick()
  const nowLink = tocRef.value?.querySelector('a.now')
  nowLink?.scrollIntoView({ block: 'center', behavior: 'smooth' })
}

function stopCachePoll() {
  if (cachePollTimer) {
    clearTimeout(cachePollTimer)
    cachePollTimer = null
  }
}

async function pollCacheAhead(id: string) {
  stopCachePoll()
  try {
    const status = await getNovelCacheAheadStatus(id)
    cacheStatus.value = status
    if (status.running) {
      cachePollTimer = setTimeout(() => {
        void pollCacheAhead(id)
      }, 400)
      return
    }
    cachingAhead.value = false
    const [bookRes] = await Promise.all([
      getNovelBook(id),
      loadToc(order.value),
    ])
    book.value = bookRes.book
  } catch (error) {
    cachingAhead.value = false
    actionError.value = describeApiError(error)
  }
}

async function handleCacheAhead() {
  if (!book.value || cachingAhead.value) return
  actionError.value = ''
  cachingAhead.value = true
  cacheStatus.value = null
  try {
    await startNovelCacheAhead(book.value.id, {
      fromIndex: book.value.progress?.chapterIndex ?? firstReadableChapterIndex.value,
      count: 50,
    })
    await pollCacheAhead(book.value.id)
  } catch (error) {
    cachingAhead.value = false
    actionError.value = describeApiError(error)
  }
}

async function executeSwap(candidate: NovelSwapCandidate, force: boolean) {
  if (!book.value || !candidate.bookUrl || swappingSourceUrl.value) return
  swappingSourceUrl.value = candidate.sourceUrl
  actionError.value = ''
  let swapped = false
  try {
    const res = await swapNovelSource(book.value.id, {
      sourceId: candidate.sourceId,
      sourceUrl: candidate.sourceUrl,
      bookUrl: candidate.bookUrl,
      force,
    })
    book.value = res.book
    swapped = true
    await loadToc(order.value)
  } finally {
    swappingSourceUrl.value = ''
    // After the flag is cleared, so the new stream does not start with a frozen order.
    if (swapped && !unmounted) loadCandidates()
  }
}

async function handleSwap(candidate: NovelSwapCandidate) {
  if (!book.value || !candidate.bookUrl || swappingSourceUrl.value || swapCheck.clickCheckingUrl.value) return
  actionError.value = ''
  swapStream.lockOrder()
  try {
    await swapCheck.requestSwap(book.value.id, candidate, executeSwap)
  } catch (error) {
    actionError.value = formatSwapError(error, describeApiError)
  }
}

async function handleConfirmSwap() {
  actionError.value = ''
  try {
    await swapCheck.confirmSwap(executeSwap)
  } catch (error) {
    actionError.value = formatSwapError(error, describeApiError)
  }
}

async function handleRemove() {
  if (!book.value || removing.value) return
  removing.value = true
  actionError.value = ''
  try {
    await removeNovelFromShelf(book.value.id)
    await router.push('/novel')
  } catch (error) {
    actionError.value = describeApiError(error)
    removing.value = false
  }
}

watch(bookId, () => {
  stopCachePoll()
  cachingAhead.value = false
  void loadPage()
})

onMounted(() => {
  void loadPage()
})

onUnmounted(() => {
  unmounted = true
  stopCachePoll()
  pageController?.abort()
  tocController?.abort()
  swapStream.stop()
})
</script>

<template>
  <div class="novel-scope">
    <NovelSubnav />

    <p v-if="loadingBook && !book" class="meta" role="status">正在加载书籍详情…</p>
    <p v-else-if="errorMessage" class="novel-note" role="alert">{{ errorMessage }}</p>

    <template v-else-if="book">
      <div class="novel-crumb">
        <RouterLink :to="{ name: 'novel-shelf' }">小说</RouterLink>
        <span>/</span>
        <RouterLink :to="{ name: 'novel-shelf' }">书架</RouterLink>
        <span>/</span>
        <span>{{ book.title }}</span>
      </div>

      <section class="bh">
        <NovelCover :title="book.title" :author="book.author" :cover-url="book.coverUrl" />

        <div>
          <span class="kicker">
            {{ book.kind === 'local_txt' ? '本地 TXT' : `网络书源 · ${book.sourceName}` }}
            <template v-if="book.localEncoding"> · {{ book.localEncoding }}</template>
          </span>
          <h1>{{ book.title }}</h1>
          <div class="by">
            {{ book.author || '未知作者' }}
            <template v-if="book.tags.length > 0"> · {{ book.tags.join(' · ') }}</template>
          </div>

          <div class="facts">
            <div>
              <b>{{ book.totalChapters }}</b>
              <span>章</span>
            </div>
            <div>
              <b>{{ book.progress ? book.progress.chapterIndex + 1 : 0 }}</b>
              <span>读到</span>
            </div>
            <div>
              <b>{{ book.cachedCount }}</b>
              <span>已缓存</span>
            </div>
            <div v-if="book.kind === 'network'">
              <b>{{ candidates.length }}</b>
              <span>个书源有</span>
            </div>
          </div>

          <p v-if="book.intro" class="intro">{{ book.intro }}</p>

          <div class="actions">
            <RouterLink
              class="novel-btn primary"
              :to="{ name: 'novel-reader', params: { id: book.id, chapter: primaryReadChapterIndex } }"
            >
              {{ book.progress ? `接着读第 ${book.progress.chapterIndex + 1} 章` : '开始阅读' }}
            </RouterLink>

            <button
              type="button"
              class="novel-btn ghost"
              :disabled="cachingAhead || book.totalChapters === 0"
              @click="handleCacheAhead"
            >
              {{ cacheAheadLabel }}
            </button>

            <a class="novel-btn ghost" :href="novelExportTxtUrl(book.id)" download>
              导出 TXT
            </a>

            <template v-if="!confirmRemove">
              <button type="button" class="novel-btn ghost" @click="confirmRemove = true">
                移出书架
              </button>
            </template>
            <template v-else>
              <button type="button" class="novel-btn danger" :disabled="removing" @click="handleRemove">
                {{ removing ? '移出中…' : '确认移出' }}
              </button>
              <button type="button" class="novel-btn ghost" :disabled="removing" @click="confirmRemove = false">
                取消
              </button>
            </template>
          </div>
        </div>
      </section>

      <p v-if="actionError" class="novel-note" role="alert">{{ actionError }}</p>

      <div class="cols novel-sec">
        <section>
          <div class="novel-sec-head">
            <h2>目录</h2>
            <span class="meta">{{ tocTotalChapters }} 章</span>
            <span class="tools">
              <span class="novel-seg" role="group" aria-label="目录排序">
                <button type="button" :aria-pressed="order === 'asc'" @click="setOrder('asc')">正序</button>
                <button type="button" :aria-pressed="order === 'desc'" @click="setOrder('desc')">倒序</button>
              </span>
              <button type="button" class="novel-btn sm ghost" @click="jumpToCurrent">跳到读到的地方</button>
            </span>
          </div>

          <div v-if="segments.length > 1" class="toc-segs">
            <button
              v-for="(seg, idx) in segments"
              :key="seg.label"
              type="button"
              class="novel-chip"
              :class="{ on: idx === activeSegment }"
              @click="activeSegment = idx"
            >
              {{ seg.label }}
            </button>
          </div>

          <p v-if="loadingToc" class="meta" role="status">正在加载目录…</p>
          <p v-else-if="renderedTocEntries.length === 0" class="novel-note">暂无目录章节。</p>
          <div v-else ref="tocRef" class="toc">
            <template v-for="entry in renderedTocEntries" :key="entry.key">
              <div v-if="entry.type === 'vol'" class="vol">{{ entry.title }}</div>
              <RouterLink
                v-else
                :to="{ name: 'novel-reader', params: { id: book.id, chapter: entry.item.index } }"
                :class="{ read: entry.item.readState === 'read', now: entry.item.readState === 'current' }"
              >
                <span>{{ entry.item.title }}</span>
                <span v-if="entry.item.isCached" class="c">缓</span>
                <span v-if="entry.item.readState === 'current'" class="n">读到这</span>
              </RouterLink>
            </template>
          </div>
        </section>

        <aside id="swap">
          <div class="novel-sec-head">
            <h2>换源</h2>
            <span class="tools">
              <button
                type="button"
                class="novel-btn sm ghost"
                :disabled="loadingCandidates || book.kind === 'local_txt'"
                @click="loadCandidates"
              >
                重新测速
              </button>
            </span>
          </div>

          <div
            class="swap"
            @focusin="swapStream.setListFocused(true)"
            @focusout="onSwapListFocusOut"
          >
            <div class="h">
              <span>同名同作者的书</span>
              <span class="sp meta">
                {{ loadingCandidates ? '测速中…' : `${candidates.length} 个候选` }}
              </span>
            </div>

            <div v-if="book.kind === 'local_txt'" class="r">
              <span class="dot off"></span>
              <span>本地 TXT 不支持换源</span>
              <span class="ms">—</span>
            </div>

            <div v-else-if="loadingCandidates && candidates.length === 0" class="r">
              <span class="dot off"></span>
              <span>正在测速搜索可用书源…</span>
              <span class="ms">—</span>
            </div>

            <div v-else-if="candidates.length === 0" class="r">
              <span class="dot off"></span>
              <span>暂未找到其他可用书源</span>
              <span class="ms">—</span>
            </div>

            <template v-else>
              <div
                v-for="c in orderedCandidates"
                :key="`${c.sourceId}-${c.sourceUrl}`"
                class="r"
                :class="{ cur: c.isCurrent }"
              >
                <span class="dot" :class="candidateDotClass(c)"></span>
                <span>
                  <b>{{ c.sourceName }}</b>
                  <small>{{ candidateSubtitle(c) }}</small>
                </span>
                <span class="ms">
                  {{ formatElapsed(c.elapsedMs) }}
                  <template v-if="!c.isCurrent && !(c.needsLogin && !c.loggedIn) && c.bookUrl">
                    <br>
                    <button
                      type="button"
                      class="novel-btn sm ghost"
                      style="margin-top: 4px"
                      :disabled="Boolean(swappingSourceUrl) || swapCheck.clickCheckingUrl.value === c.sourceUrl"
                      @click="handleSwap(c)"
                    >
                      {{
                        swappingSourceUrl === c.sourceUrl
                          ? '切换中…'
                          : swapCheck.clickCheckingUrl.value === c.sourceUrl
                            ? '核对中…'
                            : '换到这里'
                      }}
                    </button>
                  </template>
                </span>
                <div
                  v-if="swapCheck.pendingConfirm.value?.candidate.sourceUrl === c.sourceUrl"
                  class="swap-confirm"
                >
                  <span class="swap-confirm-msg">{{ swapCheck.pendingConfirm.value?.message }}</span>
                  <span class="swap-confirm-acts">
                    <button
                      type="button"
                      class="novel-btn sm"
                      :class="swapCheck.pendingConfirm.value?.verdict === 'mismatch' ? 'danger' : 'primary'"
                      :disabled="Boolean(swappingSourceUrl)"
                      @click="handleConfirmSwap"
                    >
                      仍然换
                    </button>
                    <button
                      type="button"
                      class="novel-btn sm ghost"
                      :disabled="Boolean(swappingSourceUrl)"
                      @click="swapCheck.cancelConfirm()"
                    >
                      算了
                    </button>
                  </span>
                </div>
              </div>
            </template>
          </div>
        </aside>
      </div>
    </template>
  </div>
</template>
