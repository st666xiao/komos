<script setup lang="ts">
import { onUnmounted, reactive, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  getNovelSourceLoginStatus,
  getNovelSourceLoginUi,
  loginNovelSource,
  logoutNovelSource,
  type NovelLoginUiResponse,
} from '../../api/novel'

const props = defineProps<{
  open: boolean
  sourceId: string
  sourceName: string
}>()

const emit = defineEmits<{
  close: []
  updated: []
}>()

let dialogCounter = 0
const uid = ++dialogCounter
const titleId = `novel-login-title-${uid}`

const loading = ref(false)
const submitting = ref(false)
const errorMsg = ref('')
const statusNote = ref('')
const loggedIn = ref(false)
const loginUi = ref<NovelLoginUiResponse | null>(null)
const values = reactive<Record<string, string>>({})

let activeController: AbortController | null = null

function clearValues() {
  for (const key of Object.keys(values)) {
    delete values[key]
  }
}

function fieldId(index: number) {
  return `novel-login-fld-${uid}-${index}`
}

async function loadDialogData() {
  activeController?.abort()
  activeController = null

  if (!props.open || !props.sourceId) return

  const controller = new AbortController()
  activeController = controller
  loading.value = true
  errorMsg.value = ''
  statusNote.value = ''
  loginUi.value = null
  clearValues()

  try {
    const [ui, status] = await Promise.all([
      getNovelSourceLoginUi(props.sourceId, controller.signal),
      getNovelSourceLoginStatus(props.sourceId, controller.signal),
    ])
    if (controller.signal.aborted) return
    loginUi.value = ui
    loggedIn.value = status.loggedIn
    for (const field of ui.fields) {
      if (field.type !== 'button') {
        values[field.name] = ''
      }
    }
  } catch (err) {
    if (controller.signal.aborted) return
    errorMsg.value = describeApiError(err)
  } finally {
    if (activeController === controller) {
      activeController = null
    }
    if (!controller.signal.aborted) {
      loading.value = false
    }
  }
}

watch(
  () => [props.open, props.sourceId] as const,
  () => {
    void loadDialogData()
  },
  { immediate: true },
)

onUnmounted(() => {
  activeController?.abort()
})

function handleFieldButton(action?: string | null) {
  if (!action) {
    statusNote.value = '该按钮动作需要由书源脚本处理，请填写表单后点击登录。'
    return
  }
  if (/^https?:\/\//i.test(action)) {
    window.open(action, '_blank', 'noopener,noreferrer')
    return
  }
  statusNote.value = `动作提示：${action}`
}

async function handleSubmit() {
  if (loading.value || submitting.value || !props.sourceId) return
  submitting.value = true
  errorMsg.value = ''
  statusNote.value = ''
  try {
    const payload: Record<string, string> = {}
    for (const [k, v] of Object.entries(values)) {
      payload[k] = v
    }
    const res = await loginNovelSource(props.sourceId, payload)
    loggedIn.value = res.loggedIn
    if (!res.loggedIn) {
      errorMsg.value = res.message?.trim() || '登录未成功，请检查填写内容。'
      return
    }
    emit('updated')
    emit('close')
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    submitting.value = false
  }
}

async function handleLogout() {
  if (submitting.value || !props.sourceId) return
  submitting.value = true
  errorMsg.value = ''
  statusNote.value = ''
  try {
    const res = await logoutNovelSource(props.sourceId)
    loggedIn.value = res.loggedIn
    statusNote.value = '已退出当前书源登录状态。'
    emit('updated')
  } catch (err) {
    errorMsg.value = describeApiError(err)
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div v-if="open" class="novel-scrim novel-scope" @click.self="emit('close')" @keydown.esc="emit('close')">
    <div class="novel-dlg" role="dialog" aria-modal="true" :aria-labelledby="titleId">
      <h2 :id="titleId">登录「{{ sourceName }}」</h2>
      <p class="sub">表单是书源自己定义的（Legado 的 loginUi）。账号只存在你的服务器上，加密保存，不会出现在日志里。</p>

      <div class="login-status-bar">
        <span class="login-status-pill">
          <span class="dot" :class="loggedIn ? '' : 'warn'" aria-hidden="true" />
          <span>当前状态：{{ loggedIn ? '已登录' : '未登录' }}</span>
        </span>
        <button
          v-if="loggedIn"
          type="button"
          class="novel-btn sm ghost"
          :disabled="submitting || loading"
          @click="handleLogout"
        >
          退出登录
        </button>
      </div>

      <p v-if="loading" class="meta" role="status">正在读取登录表单…</p>

      <form v-else @submit.prevent="handleSubmit">
        <template v-if="loginUi && loginUi.fields.length > 0">
          <div v-for="(field, idx) in loginUi.fields" :key="`${field.name}-${idx}`" class="fld">
            <template v-if="field.type === 'button'">
              <button
                type="button"
                class="novel-btn sm ghost"
                :disabled="submitting"
                @click="handleFieldButton(field.action)"
              >
                {{ field.name }}
              </button>
            </template>
            <template v-else>
              <label :for="fieldId(idx)">{{ field.name }}</label>
              <input
                :id="fieldId(idx)"
                v-model="values[field.name]"
                :type="field.type === 'password' ? 'password' : 'text'"
                :autocomplete="field.type === 'password' ? 'current-password' : 'off'"
              >
            </template>
          </div>
        </template>
        <p v-else class="meta">该书源未定义表单字段。</p>

        <p v-if="statusNote" class="dlg-note" role="status">{{ statusNote }}</p>
        <p v-if="errorMsg" class="dlg-err" role="alert">{{ errorMsg }}</p>

        <div class="dfoot">
          <button type="button" class="novel-btn ghost" :disabled="submitting" @click="emit('close')">取消</button>
          <button type="submit" class="novel-btn primary" :disabled="loading || submitting">
            {{ submitting ? '登录中…' : '登录' }}
          </button>
        </div>
      </form>
    </div>
  </div>
</template>

<style scoped>
.login-status-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 8px 12px;
  margin-bottom: 14px;
  border: 1px solid var(--line);
  background: var(--paper);
  font-size: 12px;
}

.login-status-pill {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}

.dlg-err {
  margin-top: 10px;
  padding: 8px 10px;
  border-left: 3px solid var(--hanko);
  background: var(--paper);
  color: var(--hanko);
  font-size: 12px;
}

.dlg-note {
  margin-top: 10px;
  font-size: 12px;
  color: var(--dim);
}
</style>
