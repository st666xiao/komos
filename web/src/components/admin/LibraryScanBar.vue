<script setup lang="ts">
import { computed } from 'vue'
import type { LibraryScan } from '../../api/sse'
import { t } from '../../i18n'

const props = defineProps<{ scan: LibraryScan }>()
const number = new Intl.NumberFormat('zh-CN')
const percent = computed(() => props.scan.total ? Math.floor(100 * props.scan.done / props.scan.total) : 0)
</script>

<template>
  <div class="scan">
    <span v-if="scan.phase === 'QUEUED'" class="admin-badge">{{ t('adminScanQueued') }}</span>
    <template v-else>
      <span>{{ t('adminScanning') }}</span>
      <template v-if="scan.total !== null">
        <progress :value="scan.done" :max="scan.total || 1" :aria-label="t('adminScanProgress')" />
        <b class="admin-meta">{{ t('adminScanCounts', { done: number.format(scan.done), total: number.format(scan.total), percent }) }}</b>
      </template>
      <template v-else>
        <span class="scanbar" aria-hidden="true"><i /></span>
        <b class="admin-meta">{{ t('adminScanFound', { count: number.format(scan.done) }) }}</b>
      </template>
    </template>
  </div>
</template>

<style scoped>
.scan { display: flex; align-items: center; gap: 10px; font-size: 12px; }
.scan > span:first-child { white-space: nowrap; flex: none; }
.scan b { white-space: nowrap; font-weight: 400; }
progress { flex: 1; min-width: 60px; max-width: 420px; height: 6px; border: 0; appearance: none; background: var(--line); }
progress::-webkit-progress-bar { background: var(--line); }
progress::-webkit-progress-value { background: var(--hanko); }
progress::-moz-progress-bar { background: var(--hanko); }
.scanbar { position: relative; overflow: hidden; flex: 1; min-width: 60px; max-width: 420px; height: 6px; background: var(--line); }
.scanbar i { display: block; width: 22%; height: 100%; background: var(--hanko); animation: scan 2s infinite var(--snap); }
@keyframes scan { from { translate: -100%; } to { translate: 465%; } }
@media (prefers-reduced-motion: reduce) { .scanbar i { animation: none; translate: 60%; } }
@container room (max-width: 620px) {
  .scan { flex-wrap: wrap; gap: 4px 8px; }
  .scan :is(progress, .scanbar) { order: 3; flex-basis: 100%; max-width: none; }
  .scan b { margin-inline-start: auto; }
}
</style>
