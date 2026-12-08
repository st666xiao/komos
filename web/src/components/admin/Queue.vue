<script setup lang="ts">
import { inject, onUnmounted, ref, shallowRef, watch } from 'vue'
import { cancelTask, clearTasks, listTasks, type TaskItem } from '../../api/admin'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { formatDate } from '../me/details'
import { adminContext } from './context'

const props = defineProps<{ compact?: boolean }>()
const { queue, connection, revision } = inject(adminContext)!
const tasks = shallowRef<TaskItem[]>()
const error = ref('')
const message = ref('')
const busy = ref(false)
const cancellingKey = ref<string>()
let controller: AbortController | undefined
const names = {
  ScanLibrary: 'adminScan', AnalyzeBook: 'adminAnalyze', HashBookKoreader: 'adminHashKOReader',
  RefreshBookMetadata: 'adminMetadata', RefreshSeriesMetadata: 'adminSeriesMetadata',
  EmptyTrash: 'adminEmptyTrash', FindBookThumbnailsToRegenerate: 'adminFindThumbnails',
  GenerateBookThumbnail: 'adminGenerateThumbnails',
} as const

function taskLabel(task: Pick<TaskItem, 'type' | 'deep'>) {
  if (task.type === 'ScanLibrary' && task.deep) return t('adminDeepScan')
  return task.type in names ? t(names[task.type as keyof typeof names]) : task.type
}

async function loadTasks() {
  if (props.compact) return
  controller?.abort()
  const request = new AbortController()
  controller = request
  try {
    const rows = await listTasks(request.signal)
    if (!request.signal.aborted) tasks.value = rows
  } catch (cause) {
    if (!request.signal.aborted) error.value = describeApiError(cause)
  }
}

watch([queue, revision], () => {
  if (!props.compact) void loadTasks()
}, { immediate: true })

onUnmounted(() => controller?.abort())

async function cancelOne(key: string) {
  cancellingKey.value = key
  error.value = ''
  message.value = ''
  try {
    await cancelTask(key)
    message.value = t('adminTaskCancelled')
    await loadTasks()
  } catch (cause) { error.value = describeApiError(cause) }
  finally { cancellingKey.value = undefined }
}

async function cancel() {
  if (!window.confirm(t('adminClearConfirm'))) return
  busy.value = true
  error.value = ''
  message.value = ''
  try {
    message.value = t('adminCleared', { count: await clearTasks() })
    await loadTasks()
  } catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}
</script>

<template>
  <div class="admin-block-head">
    <h2>{{ t('adminQueue') }}</h2>
    <div class="admin-head-tools">
      <button v-if="!compact" class="admin-link" @click="loadTasks">{{ t('adminRefresh') }}</button>
      <small class="admin-meta">{{ t(connection ? 'adminLive' : 'adminConnecting') }}</small>
    </div>
  </div>
  <div class="admin-queue">
    <p v-if="compact ? !queue : (tasks === undefined && !queue)" class="admin-meta">{{ t('adminWaitingQueue') }}</p>
    <p v-else-if="compact ? queue?.count === 0 : !tasks?.length && !queue?.count">{{ t('adminQueueEmpty') }}</p>
    <template v-else>
      <ul v-if="queue?.count" class="admin-bars">
        <li v-for="(count, name) in queue.countByType" :key="name">
          <span>{{ name in names ? t(names[name as keyof typeof names]) : name }}</span>
          <progress :value="count" :max="queue.count" :aria-label="String(name)" />
          <b class="admin-meta">{{ count }}</b>
        </li>
      </ul>
      <table v-if="!compact && tasks?.length" class="admin-table admin-task-table">
        <thead><tr>
          <th scope="col">{{ t('adminTaskType') }}</th>
          <th scope="col">{{ t('adminTarget') }}</th>
          <th scope="col">{{ t('adminTaskTime') }}</th>
          <th scope="col">{{ t('adminTaskAction') }}</th>
        </tr></thead>
        <tbody>
          <tr v-for="task in tasks" :key="task.key">
            <td>
              <div class="admin-task-type">
                <span>{{ taskLabel(task) }}</span>
                <span class="admin-badge" :class="task.status === 'RUNNING' ? 'ok' : ''">
                  {{ t(task.status === 'RUNNING' ? 'adminTaskStatusRunning' : 'adminTaskStatusQueued') }}
                </span>
              </div>
            </td>
            <td>
              <RouterLink v-if="task.targetType === 'BOOK' && task.targetId" class="admin-link" :to="{ name: 'book', params: { id: task.targetId } }">
                {{ task.targetName ?? task.targetId }}
              </RouterLink>
              <RouterLink v-else-if="task.targetType === 'SERIES' && task.targetId" class="admin-link" :to="{ name: 'series', params: { id: task.targetId } }">
                {{ task.targetName ?? task.targetId }}
              </RouterLink>
              <span v-else-if="task.targetId">{{ task.targetName ?? task.targetId }}</span>
              <span v-else class="admin-meta">{{ t('adminTaskSystem') }}</span>
            </td>
            <td class="admin-meta">
              <div>{{ t('adminTaskEnqueued') }}：{{ formatDate(task.enqueuedAt, true) }}</div>
              <div v-if="task.startedAt">{{ t('adminTaskStarted') }}：{{ formatDate(task.startedAt, true) }}</div>
            </td>
            <td>
              <button v-if="task.cancellable" class="admin-btn small" :disabled="busy || cancellingKey === task.key"
                @click="cancelOne(task.key)">{{ t('adminTaskCancel') }}</button>
              <span v-else class="admin-meta">—</span>
            </td>
          </tr>
        </tbody>
      </table>
    </template>
    <div class="admin-actions">
      <button class="admin-btn small" :disabled="busy || (compact ? !queue?.count : !(queue?.count || tasks?.some(item => item.cancellable)))" @click="cancel">
        {{ t('adminClearQueue') }}
      </button>
      <RouterLink v-if="compact" class="admin-link" to="/admin/history">{{ t('adminOpenHistory') }} →</RouterLink>
    </div>
    <p v-if="message" role="status">{{ message }}</p>
    <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
  </div>
</template>
