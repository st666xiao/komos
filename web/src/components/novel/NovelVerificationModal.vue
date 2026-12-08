<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  cancelNovelVerification,
  listNovelVerifications,
  submitNovelVerification,
  type NovelVerificationItem,
} from '../../api/novel'
import { subscribeEvents } from '../../api/sse'

const queue = ref<NovelVerificationItem[]>([])
const now = ref(Date.now())
const code = ref('')
const submitting = ref(false)
const refreshing = ref(false)
const errorMsg = ref('')
const refreshNote = ref('')

let unsubscribeSse: (() => void) | null = null
let tickTimer: ReturnType<typeof setInterval> | null = null
let syncController: AbortController | null = null

function isExpired(item: NovelVerificationItem, timestamp: number): boolean {
  const expires = Date.parse(item.expiresAt)
  return Number.isFinite(expires) && expires <= timestamp
}

function sortAndFilterQueue(items: NovelVerificationItem[], timestamp: number): NovelVerificationItem[] {
  const map = new Map<string, NovelVerificationItem>()
  for (const item of items) {
    if (!isExpired(item, timestamp)) {
      map.set(item.requestId, item)
    }
  }
  return Array.from(map.values()).sort((a, b) => {
    const ta = Date.parse(a.createdAt)
    const tb = Date.parse(b.createdAt)
    if (Number.isFinite(ta) && Number.isFinite(tb) && ta !== tb) return ta - tb
    return a.createdAt.localeCompare(b.createdAt)
  })
}

function enqueue(item: NovelVerificationItem) {
  now.value = Date.now()
  queue.value = sortAndFilterQueue([...queue.value, item], now.value)
}

function dequeue(requestId: string) {
  queue.value = queue.value.filter(item => item.requestId !== requestId)
}

async function syncQueue() {
  syncController?.abort()
  const controller = new AbortController()
  syncController = controller
  try {
    const res = await listNovelVerifications(controller.signal)
    if (controller.signal.aborted) return
    now.value = Date.now()
    queue.value = sortAndFilterQueue(res.items, now.value)
  } catch {
    // non-fatal sync retry on next SSE open or event
  } finally {
    if (syncController === controller) {
      syncController = null
    }
  }
}

function startTimer() {
  if (tickTimer !== null) return
  tickTimer = setInterval(() => {
    const currentNow = Date.now()
    now.value = currentNow
    if (queue.value.some(item => isExpired(item, currentNow))) {
      queue.value = sortAndFilterQueue(queue.value, currentNow)
    }
  }, 1000)
}

function stopTimer() {
  if (tickTimer !== null) {
    clearInterval(tickTimer)
    tickTimer = null
  }
}

const current = computed(() => queue.value[0] ?? null)

const remainingSeconds = computed(() => {
  if (!current.value) return 0
  const expires = Date.parse(current.value.expiresAt)
  if (!Number.isFinite(expires)) return 0
  return Math.max(0, Math.ceil((expires - now.value) / 1000))
})

watch(
  () => queue.value.length > 0,
  hasItems => {
    if (hasItems) startTimer()
    else stopTimer()
  },
  { immediate: true },
)

watch(
  () => current.value?.requestId,
  () => {
    code.value = ''
    errorMsg.value = ''
    refreshNote.value = ''
  },
)

onMounted(() => {
  void syncQueue()
  unsubscribeSse = subscribeEvents(
    {
      NovelVerificationRequired: item => {
        enqueue(item)
      },
    },
    state => {
      if (state === 'open') {
        void syncQueue()
      }
    },
  )
})

onUnmounted(() => {
  stopTimer()
  syncController?.abort()
  unsubscribeSse?.()
  unsubscribeSse = null
})

async function refreshImage() {
  if (!current.value || refreshing.value || submitting.value) return
  const activeId = current.value.requestId
  const prevUrl = current.value.imageDataUrl
  refreshing.value = true
  refreshNote.value = ''
  errorMsg.value = ''
  try {
    const res = await listNovelVerifications()
    now.value = Date.now()
    queue.value = sortAndFilterQueue(res.items, now.value)
    const updated = queue.value.find(item => item.requestId === activeId)
    if (updated && updated.imageDataUrl === prevUrl) {
      refreshNote.value = '已同步最新状态；后端暂不支持单独刷新图片，如看不清可取消或等待超时后重试。'
    }
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    refreshing.value = false
  }
}

async function handleCancel() {
  if (!current.value || submitting.value) return
  const targetId = current.value.requestId
  submitting.value = true
  errorMsg.value = ''
  try {
    await cancelNovelVerification(targetId)
  } catch {
    // if already expired or handled on server, still clear locally
  } finally {
    dequeue(targetId)
    submitting.value = false
  }
}

async function handleSubmit() {
  if (!current.value || submitting.value) return
  const trimmed = code.value.trim()
  if (!trimmed) {
    errorMsg.value = '请输入验证码。'
    return
  }
  const targetId = current.value.requestId
  submitting.value = true
  errorMsg.value = ''
  try {
    await submitNovelVerification(targetId, trimmed)
    dequeue(targetId)
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div v-if="current" class="novel-scrim novel-scope" @keydown.esc="handleCancel">
    <div class="novel-dlg" role="dialog" aria-modal="true" aria-labelledby="novel-cap-title">
      <h2 id="novel-cap-title">输入验证码 · {{ current.sourceDomain }}</h2>
      <p class="sub">书源脚本请求人机验证，输入后将继续执行；取消或超时只影响当前书源。</p>

      <form @submit.prevent="handleSubmit">
        <div class="fld">
          <label for="novel-cap-input">验证码</label>
          <div class="cap">
            <button
              type="button"
              class="cap-img-btn"
              title="点击换一张"
              aria-label="点击换一张"
              :disabled="refreshing || submitting"
              @click="refreshImage"
            >
              <img :src="current.imageDataUrl" alt="验证码图片">
            </button>
            <input
              id="novel-cap-input"
              v-model="code"
              type="text"
              autocomplete="off"
              placeholder="看图输入"
            >
          </div>
        </div>

        <p v-if="refreshNote" class="cap-note" role="status">{{ refreshNote }}</p>
        <p v-if="errorMsg" class="cap-err" role="alert">{{ errorMsg }}</p>

        <div class="dfoot">
          <span class="meta">
            剩余 {{ remainingSeconds }} 秒<template v-if="queue.length > 1"> · 队列 {{ queue.length }} 个</template>
          </span>
          <button type="button" class="novel-btn ghost" :disabled="submitting" @click="handleCancel">取消</button>
          <button type="submit" class="novel-btn primary" :disabled="submitting">
            {{ submitting ? '提交中…' : '提交' }}
          </button>
        </div>
      </form>
    </div>
  </div>
</template>

<style scoped>
.cap-err {
  margin-top: 10px;
  padding: 8px 10px;
  border-left: 3px solid var(--hanko);
  background: var(--paper);
  color: var(--hanko);
  font-size: 12px;
}

.cap-note {
  margin-top: 8px;
  font-size: 12px;
  color: var(--dim);
}
</style>
