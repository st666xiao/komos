<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { getActuatorInfo, getAdminStats, type ActuatorInfo, type AdminStats } from '../../api/adminHistoryStats'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { formatDurationZh } from '../../lib/g5-settings'

const controller = new AbortController()
onUnmounted(() => controller.abort())

const stats = ref<AdminStats>()
const actuator = ref<ActuatorInfo>()
const loading = ref(true)
const error = ref('')

async function load() {
  loading.value = true
  error.value = ''
  try {
    const [statsData, actuatorData] = await Promise.all([
      getAdminStats(controller.signal, false),
      getActuatorInfo(controller.signal).catch(() => undefined),
    ])
    if (controller.signal.aborted) return
    stats.value = statsData
    actuator.value = actuatorData
  } catch (cause) {
    if (!controller.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!controller.signal.aborted) loading.value = false
  }
}

void load()

const version = computed(() => stats.value?.process.version || actuator.value?.build?.version || '—')
const commit = computed(() => {
  const c = stats.value?.process.commit || actuator.value?.git?.commit?.id
  return c && c !== 'unknown' ? c : 'unknown'
})
const buildTimeRaw = computed(() => {
  const b = stats.value?.process.buildTime || actuator.value?.git?.commit?.time
  return b && b !== 'unknown' ? b : ''
})
const buildDate = computed(() => (buildTimeRaw.value ? buildTimeRaw.value.slice(0, 10) : '—'))
const uptime = computed(() =>
  stats.value ? formatDurationZh(stats.value.process.uptimeSeconds) : '—',
)
const branch = computed(() => {
  const b = actuator.value?.git?.branch
  return b && b !== 'unknown' ? b : ''
})
</script>

<template>
  <section class="g5-updates">
    <header class="admin-heading">
      <div>
        <h1>{{ t('adminUpdates') }}</h1>
        <p>{{ t('adminUpdatesLead') }}</p>
      </div>
    </header>

    <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
    <p v-else-if="loading" class="admin-meta" style="margin-top: 12px" role="status">{{ t('loading') }}</p>

    <template v-if="stats">
      <div class="g5-ver">
        <div>
          <span>{{ t('adminUpdatesRunning') }}</span>
          <b>{{ version }}</b>
          <span>{{ t('adminUpdatesBuildMeta', { time: buildDate, commit, uptime }) }}</span>
        </div>
        <div>
          <span>{{ t('adminUpdatesLatest') }}</span>
          <b>—</b>
          <span>{{ t('adminUpdatesNoFeed') }}</span>
        </div>
      </div>

      <div class="g5-rel-list">
        <details open>
          <summary>
            <b>{{ version }}</b>
            <span class="tag cur">{{ t('adminUpdatesRunning') }}</span>
            <span class="admin-meta">{{ buildDate }}</span>
          </summary>
          <ul>
            <li>{{ t('adminUpdatesLocalBuild') }}</li>
            <li v-if="branch">分支：{{ branch }} · 提交：<code>{{ commit }}</code></li>
            <li v-if="buildTimeRaw">构建时间：<code>{{ buildTimeRaw }}</code></li>
          </ul>
        </details>
      </div>
    </template>
  </section>
</template>
