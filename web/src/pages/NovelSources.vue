<script setup lang="ts">
import { computed, nextTick, onBeforeUpdate, onMounted, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { describeApiError } from '../api/client'
import {
  deleteNovelSource,
  getTestAllNovelSourcesStatus,
  listNovelSources,
  reorderNovelSources,
  startTestAllNovelSources,
  testNovelSource,
  updateNovelSource,
  type NovelSourceSummary,
  type NovelTestAllStatus,
} from '../api/novel'
import { subscribeEvents } from '../api/sse'
import NovelLoginDialog from '../components/novel/NovelLoginDialog.vue'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import { sourceStatusInfo } from '../lib/novel'

type StatusFilter = 'all' | 'usable' | 'attention' | 'disabled'

const route = useRoute()

const loading = ref(true)
const errorMsg = ref('')
const noticeMsg = ref('')
const allSources = ref<NovelSourceSummary[]>([])
const groups = ref<string[]>([])

const statusFilter = ref<StatusFilter>('all')
const groupFilter = ref('')
const keyword = ref('')

const busyIds = ref<Set<string>>(new Set())
const testingIds = ref<Set<string>>(new Set())
const reordering = ref(false)
const startingTestAll = ref(false)

const testAll = ref<NovelTestAllStatus>({
  running: false,
  total: 0,
  completed: 0,
  passed: 0,
  failed: 0,
  currentSourceName: null,
})

const loginTarget = ref<NovelSourceSummary | null>(null)
const deleteTarget = ref<NovelSourceSummary | null>(null)
const deleting = ref(false)

const dragId = ref<string | null>(null)
const dragOverId = ref<string | null>(null)
const handleRefs = ref<Array<HTMLButtonElement | null>>([])
const rowRefs = ref<Array<HTMLElement | null>>([])

let loadController: AbortController | null = null
let testAllPollTimer: ReturnType<typeof setInterval> | null = null
let unsubscribeSse: (() => void) | null = null
let wasTestAllRunning = false

const highlightedIds = computed(() => {
  const raw = route.query.highlight
  const val = Array.isArray(raw) ? raw.join(',') : (raw ?? '')
  return new Set(
    val
      .split(',')
      .map(s => s.trim())
      .filter(Boolean),
  )
})

const hasAnyAttention = computed(() =>
  allSources.value.some(item => sourceStatusInfo(item).needsAttention),
)

const counts = computed(() => {
  let usable = 0
  let attention = 0
  let disabled = 0
  for (const s of allSources.value) {
    if (!s.enabled) {
      disabled += 1
    } else if (sourceStatusInfo(s).needsAttention) {
      attention += 1
    } else {
      usable += 1
    }
  }
  return {
    all: allSources.value.length,
    usable,
    attention,
    disabled,
  }
})

const isFiltered = computed(
  () => statusFilter.value !== 'all' || groupFilter.value !== '' || keyword.value.trim() !== '',
)

const filteredSources = computed(() => {
  const kw = keyword.value.trim().toLowerCase()
  return allSources.value.filter(s => {
    if (statusFilter.value === 'disabled' && s.enabled) return false
    if (statusFilter.value === 'attention' && (!s.enabled || !sourceStatusInfo(s).needsAttention)) return false
    if (statusFilter.value === 'usable' && (!s.enabled || sourceStatusInfo(s).needsAttention)) return false
    if (groupFilter.value && s.group !== groupFilter.value) return false
    if (kw) {
      const hay = `${s.name} ${s.sourceUrl} ${s.group}`.toLowerCase()
      if (!hay.includes(kw)) return false
    }
    return true
  })
})

const testAllPercent = computed(() => {
  if (!testAll.value.total) return 0
  return Math.min(100, Math.round((testAll.value.completed / testAll.value.total) * 100))
})

function setHandleRef(el: unknown, index: number) {
  handleRefs.value[index] = el instanceof HTMLButtonElement ? el : null
}

function setRowRef(el: unknown, index: number) {
  rowRefs.value[index] = el instanceof HTMLElement ? el : null
}

onBeforeUpdate(() => {
  handleRefs.value = []
  rowRefs.value = []
})

async function loadSources() {
  loadController?.abort()
  const controller = new AbortController()
  loadController = controller
  errorMsg.value = ''
  try {
    const res = await listNovelSources({ status: 'all' }, controller.signal)
    if (controller.signal.aborted) return
    allSources.value = res.items
    groups.value = res.groups
  } catch (err) {
    if (controller.signal.aborted) return
    errorMsg.value = describeApiError(err)
  } finally {
    if (loadController === controller) {
      loadController = null
    }
    if (!controller.signal.aborted) {
      loading.value = false
    }
  }
}

function applyTestAllStatus(next: NovelTestAllStatus) {
  const prevRunning = wasTestAllRunning
  testAll.value = next
  wasTestAllRunning = next.running
  if (prevRunning && !next.running) {
    stopTestAllPoll()
    void loadSources()
  }
}

async function pollTestAllStatus() {
  try {
    const status = await getTestAllNovelSourcesStatus()
    applyTestAllStatus(status)
    if (!status.running) {
      stopTestAllPoll()
    }
  } catch {
    // ignore transient poll failure
  }
}

function startTestAllPoll() {
  if (testAllPollTimer !== null) return
  testAllPollTimer = setInterval(() => {
    void pollTestAllStatus()
  }, 600)
}

function stopTestAllPoll() {
  if (testAllPollTimer !== null) {
    clearInterval(testAllPollTimer)
    testAllPollTimer = null
  }
}

watch(
  () => testAll.value.running,
  running => {
    if (running) {
      startTestAllPoll()
    } else {
      stopTestAllPoll()
    }
  },
)

onMounted(async () => {
  await loadSources()
  await pollTestAllStatus()
  unsubscribeSse = subscribeEvents(
    {
      NovelSourceTestProgress: ev => {
        applyTestAllStatus(ev)
      },
    },
    state => {
      if (state === 'open') {
        void pollTestAllStatus()
      }
    },
  )
})

onUnmounted(() => {
  loadController?.abort()
  stopTestAllPoll()
  unsubscribeSse?.()
  unsubscribeSse = null
})

function statusInfo(source: NovelSourceSummary) {
  return sourceStatusInfo(source)
}

function statusDotClass(source: NovelSourceSummary): string {
  const tone = statusInfo(source).tone
  return tone === 'ok' ? '' : tone
}

function statusLabel(source: NovelSourceSummary): string {
  return statusInfo(source).label
}

function formatLastTest(source: NovelSourceSummary): string {
  if (source.lastTestMs !== null) {
    return `${(source.lastTestMs / 1000).toFixed(1)} s`
  }
  if (source.lastTestedAt) {
    const ms = Date.parse(source.lastTestedAt)
    if (Number.isFinite(ms)) {
      return new Date(ms).toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' })
    }
  }
  return '—'
}

async function toggleEnabled(source: NovelSourceSummary) {
  if (busyIds.value.has(source.id)) return
  const nextBusy = new Set(busyIds.value)
  nextBusy.add(source.id)
  busyIds.value = nextBusy
  errorMsg.value = ''
  try {
    const res = await updateNovelSource(source.id, { enabled: !source.enabled })
    allSources.value = allSources.value.map(item => (item.id === source.id ? res.source : item))
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    const cleaned = new Set(busyIds.value)
    cleaned.delete(source.id)
    busyIds.value = cleaned
  }
}

async function handleTestSource(source: NovelSourceSummary) {
  if (testingIds.value.has(source.id)) return
  const nextTesting = new Set(testingIds.value)
  nextTesting.add(source.id)
  testingIds.value = nextTesting
  errorMsg.value = ''
  noticeMsg.value = ''
  try {
    const res = await testNovelSource(source.id)
    allSources.value = allSources.value.map(item =>
      item.id === source.id
        ? { ...item, lastTestStatus: res.status, lastTestMs: res.elapsedMs }
        : item,
    )
    if (res.status === 'failed') {
      const firstFail =
        res.steps.search?.ok === false
          ? res.steps.search.message
          : res.steps.bookInfo?.ok === false
            ? res.steps.bookInfo.message
            : res.steps.toc?.ok === false
              ? res.steps.toc.message
              : res.steps.content?.ok === false
                ? res.steps.content.message
                : ''
      if (firstFail) {
        noticeMsg.value = `「${source.name}」测试未通过：${firstFail}`
      }
    }
    await loadSources()
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    const cleaned = new Set(testingIds.value)
    cleaned.delete(source.id)
    testingIds.value = cleaned
  }
}

async function handleStartTestAll() {
  if (startingTestAll.value || testAll.value.running || allSources.value.length === 0) return
  startingTestAll.value = true
  errorMsg.value = ''
  noticeMsg.value = ''
  try {
    const res = await startTestAllNovelSources()
    if (res.started || res.total > 0) {
      applyTestAllStatus({
        running: true,
        total: res.total,
        completed: 0,
        passed: 0,
        failed: 0,
        currentSourceName: null,
      })
      void pollTestAllStatus()
    } else {
      noticeMsg.value = '没有可测试的已启用书源。'
    }
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    startingTestAll.value = false
  }
}

async function commitReorder(fromIndex: number, toIndex: number, focusHandleAfter = false) {
  if (
    isFiltered.value ||
    reordering.value ||
    fromIndex === toIndex ||
    fromIndex < 0 ||
    toIndex < 0 ||
    fromIndex >= allSources.value.length ||
    toIndex >= allSources.value.length
  ) {
    return
  }

  const snapshot = allSources.value.slice()
  const next = snapshot.slice()
  const [moved] = next.splice(fromIndex, 1)
  next.splice(toIndex, 0, moved)
  allSources.value = next.map((item, idx) => ({ ...item, customOrder: idx }))

  if (focusHandleAfter) {
    await nextTick()
    handleRefs.value[toIndex]?.focus()
  }

  reordering.value = true
  errorMsg.value = ''
  try {
    await reorderNovelSources(next.map(item => item.id))
  } catch (err) {
    allSources.value = snapshot
    errorMsg.value = describeApiError(err)
  } finally {
    reordering.value = false
  }
}

function moveSource(index: number, delta: number) {
  void commitReorder(index, index + delta, true)
}

function onDragStart(event: DragEvent, source: NovelSourceSummary) {
  if (isFiltered.value || reordering.value) {
    event.preventDefault()
    return
  }
  dragId.value = source.id
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', source.id)
  }
}

function onDragOver(source: NovelSourceSummary) {
  if (!dragId.value || dragId.value === source.id) return
  dragOverId.value = source.id
}

function onDrop(target: NovelSourceSummary) {
  const fromId = dragId.value
  dragId.value = null
  dragOverId.value = null
  if (!fromId || fromId === target.id) return
  const fromIndex = allSources.value.findIndex(item => item.id === fromId)
  const toIndex = allSources.value.findIndex(item => item.id === target.id)
  void commitReorder(fromIndex, toIndex)
}

function onDragEnd() {
  dragId.value = null
  dragOverId.value = null
}

function onHandlePointerDown(event: PointerEvent, startIndex: number) {
  if (event.pointerType === 'mouse' || isFiltered.value || reordering.value) return
  const startY = event.clientY
  let active = false
  let targetIndex = startIndex

  const onMove = (moveEvent: PointerEvent) => {
    if (!active && Math.abs(moveEvent.clientY - startY) < 8) return
    active = true
    moveEvent.preventDefault()
    const y = moveEvent.clientY
    for (let i = 0; i < rowRefs.value.length; i += 1) {
      const el = rowRefs.value[i]
      if (!el) continue
      const rect = el.getBoundingClientRect()
      if (y >= rect.top && y <= rect.bottom) {
        targetIndex = i
        dragOverId.value = allSources.value[i]?.id ?? null
        break
      }
    }
  }

  const cleanup = () => {
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
    window.removeEventListener('pointercancel', cleanup)
    dragOverId.value = null
  }

  const onUp = () => {
    cleanup()
    if (active && targetIndex !== startIndex) {
      void commitReorder(startIndex, targetIndex)
    }
  }

  window.addEventListener('pointermove', onMove, { passive: false })
  window.addEventListener('pointerup', onUp)
  window.addEventListener('pointercancel', cleanup)
}

function openLogin(source: NovelSourceSummary) {
  loginTarget.value = source
}

function openDeleteConfirm(source: NovelSourceSummary) {
  deleteTarget.value = source
}

async function confirmDelete() {
  if (!deleteTarget.value || deleting.value) return
  const target = deleteTarget.value
  deleting.value = true
  errorMsg.value = ''
  try {
    await deleteNovelSource(target.id)
    allSources.value = allSources.value.filter(item => item.id !== target.id)
    deleteTarget.value = null
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <section class="novel-sources-page novel-scope">
    <NovelSubnav :attention-override="hasAnyAttention" />

    <div class="srcbar">
      <div class="novel-seg" role="group" aria-label="按状态筛选书源">
        <button type="button" :aria-pressed="statusFilter === 'all'" @click="statusFilter = 'all'">
          全部 {{ counts.all }}
        </button>
        <button type="button" :aria-pressed="statusFilter === 'usable'" @click="statusFilter = 'usable'">
          能用 {{ counts.usable }}
        </button>
        <button type="button" :aria-pressed="statusFilter === 'attention'" @click="statusFilter = 'attention'">
          要处理 {{ counts.attention }}
        </button>
        <button type="button" :aria-pressed="statusFilter === 'disabled'" @click="statusFilter = 'disabled'">
          停用 {{ counts.disabled }}
        </button>
      </div>

      <select v-model="groupFilter" class="kind-select" aria-label="按分组筛选">
        <option value="">分组：全部</option>
        <option v-for="g in groups" :key="g" :value="g">{{ g }}</option>
      </select>

      <input
        v-model="keyword"
        type="search"
        class="kind-input src-search"
        placeholder="筛选书源…"
        aria-label="筛选书源"
      >

      <span class="sp">
        <button
          type="button"
          class="novel-btn sm ghost"
          :disabled="startingTestAll || testAll.running || allSources.length === 0"
          @click="handleStartTestAll"
        >
          全部测一遍
        </button>
        <RouterLink class="novel-btn sm primary" :to="{ name: 'novel-sources-import' }">
          导入书源
        </RouterLink>
      </span>
    </div>

    <div v-if="testAll.running" class="test-all-bar" role="status">
      <span>正在测试 {{ testAll.completed }} / {{ testAll.total }}</span>
      <span v-if="testAll.currentSourceName" class="meta">{{ testAll.currentSourceName }}</span>
      <span class="track"><i :style="{ width: `${testAllPercent}%` }" /></span>
      <span class="meta">通过 {{ testAll.passed }} · 失败 {{ testAll.failed }}</span>
    </div>

    <p v-if="errorMsg" class="src-alert err" role="alert">{{ errorMsg }}</p>
    <p v-else-if="noticeMsg" class="src-alert" role="status">{{ noticeMsg }}</p>

    <p v-if="loading" class="meta" role="status">正在加载书源…</p>

    <div v-else-if="allSources.length === 0" class="novel-note">
      还没有导入任何书源。点击右上角「导入书源」粘入 Legado 书源 JSON 或链接即可开始。
    </div>

    <div v-else-if="filteredSources.length === 0" class="novel-note">
      当前筛选条件下没有书源。
    </div>

    <div v-else class="src-table">
      <div class="st h" aria-hidden="true">
        <span></span>
        <span>启用</span>
        <span>书源</span>
        <span class="hm">需要</span>
        <span class="hs">上次测试</span>
        <span>状态</span>
        <span>操作</span>
      </div>

      <div
        v-for="(s, idx) in filteredSources"
        :key="s.id"
        :ref="el => setRowRef(el, idx)"
        class="st"
        :class="{
          imported: highlightedIds.has(s.id),
          dragging: dragId === s.id,
          'drag-over': dragOverId === s.id,
        }"
        :draggable="!isFiltered && !reordering"
        @dragstart="onDragStart($event, s)"
        @dragover.prevent="onDragOver(s)"
        @drop.prevent="onDrop(s)"
        @dragend="onDragEnd"
      >
        <button
          :ref="el => setHandleRef(el, idx)"
          type="button"
          class="st-drag"
          :aria-label="`调整 ${s.name} 顺序`"
          :title="isFiltered ? '清空筛选后可调整顺序' : '上下键或拖拽调整顺序'"
          :disabled="isFiltered || reordering"
          @keydown.up.prevent="moveSource(idx, -1)"
          @keydown.down.prevent="moveSource(idx, 1)"
          @pointerdown="onHandlePointerDown($event, idx)"
        >
          ⋮⋮
        </button>

        <button
          type="button"
          class="sw"
          :class="{ on: s.enabled }"
          role="switch"
          :aria-checked="s.enabled"
          :aria-label="`${s.enabled ? '停用' : '启用'} ${s.name}`"
          :disabled="busyIds.has(s.id)"
          @click="toggleEnabled(s)"
        />

        <div class="st-name">
          <b>{{ s.name }}</b>
          <small>{{ s.group ? `${s.group} · ` : '' }}{{ s.sourceUrl }}</small>
        </div>

        <div class="needs hm">
          <span v-if="s.needsJs" class="tag">JS</span>
          <button
            v-if="s.needsLogin && s.loggedIn"
            type="button"
            class="novel-tag ok"
            title="管理登录状态"
            @click="openLogin(s)"
          >
            已登录
          </button>
          <span v-else-if="s.needsLogin" class="novel-tag warn">登录</span>
          <span v-if="s.needsBrowser" class="novel-tag warn">浏览器</span>
          <span
            v-if="s.missingJavaApis.length > 0"
            class="novel-tag bad"
            :title="s.missingJavaApis.join(', ')"
          >
            缺函数
          </span>
          <span
            v-if="!s.needsJs && !s.needsLogin && !s.needsBrowser && s.missingJavaApis.length === 0"
            class="meta"
          >
            —
          </span>
        </div>

        <span class="meta hs">{{ formatLastTest(s) }}</span>

        <span class="st-status">
          <span class="dot" :class="statusDotClass(s)" aria-hidden="true" />
          <span>{{ statusLabel(s) }}</span>
        </span>

        <span class="st-actions">
          <button
            v-if="s.needsLogin && !s.loggedIn"
            type="button"
            class="novel-btn sm primary"
            @click="openLogin(s)"
          >
            登录
          </button>
          <button
            v-else
            type="button"
            class="novel-btn sm ghost"
            :disabled="testingIds.has(s.id)"
            @click="handleTestSource(s)"
          >
            {{ testingIds.has(s.id) ? '测试中' : '测试' }}
          </button>
          <button
            type="button"
            class="novel-btn sm ghost"
            @click="openDeleteConfirm(s)"
          >
            删除
          </button>
        </span>
      </div>
    </div>

    <p class="novel-note">
      <b>状态</b>来自「测一遍」：用一个关键词跑一次搜索 → 详情 → 目录 → 第一章。四步都过就是「能用」。
      <br>
      <b>排序</b>支持拖拽或聚焦左侧手柄后按 ↑ / ↓ 方向键调整，搜书合并与换源优先顺序会同步保存。
    </p>

    <NovelLoginDialog
      :open="Boolean(loginTarget)"
      :source-id="loginTarget?.id ?? ''"
      :source-name="loginTarget?.name ?? ''"
      @close="loginTarget = null"
      @updated="void loadSources()"
    />

    <div
      v-if="deleteTarget"
      class="novel-scrim"
      @click.self="deleteTarget = null"
      @keydown.esc="deleteTarget = null"
    >
      <div class="novel-dlg" role="dialog" aria-modal="true" aria-labelledby="novel-del-title">
        <h2 id="novel-del-title">删除书源</h2>
        <p class="sub">
          确定要删除「{{ deleteTarget.name }}」吗？已在书架中的书籍不会删除，但无法再用该书源获取新章节。
        </p>
        <div class="dfoot">
          <button type="button" class="novel-btn ghost" :disabled="deleting" @click="deleteTarget = null">
            取消
          </button>
          <button type="button" class="novel-btn danger" :disabled="deleting" @click="confirmDelete">
            {{ deleting ? '删除中…' : '确认删除' }}
          </button>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.src-search {
  min-width: 140px;
  max-width: 220px;
}

.src-alert {
  padding: 10px 14px;
  margin-bottom: 12px;
  border-left: 3px solid var(--warn);
  background: var(--raised);
  font-size: 13px;
}

.src-alert.err {
  border-color: var(--hanko);
  color: var(--hanko);
}

.st.dragging {
  opacity: .55;
}

.st.drag-over {
  box-shadow: inset 0 2px 0 var(--hanko);
}

.needs .tag {
  display: inline-block;
  padding: 1px 7px;
  font: 10px var(--mono);
  border: 1px solid var(--line);
  color: var(--dim);
  white-space: nowrap;
}

@container room (max-width: 640px) {
  .src-search {
    flex: 1 1 140px;
    max-width: none;
  }

  .st {
    grid-template-columns: 20px 34px minmax(0, 1fr) auto auto;
    gap: 6px;
    padding: calc(8px + (var(--row-y) - 16px) / 2) 4px;
  }

  .st .hs {
    display: none;
  }

  .st-status {
    font-size: 12px;
    gap: 4px;
  }

  .st-actions {
    gap: 4px;
  }

  .st-actions .novel-btn.sm {
    min-height: 28px;
    padding: 0 8px;
    font-size: 12px;
  }

  .sw {
    width: 34px;
  }

  .sw.on::after {
    left: 16px;
  }
}
</style>
