<script setup lang="ts">
import { t } from '../../i18n'

defineProps<{ count: number; title?: string; busy: boolean; raised?: boolean }>()
defineEmits<{ undo: [] }>()
</script>

<template>
  <div class="hide-toast" :class="{ raised }">
    <span role="status">{{ title ? t('triageHiddenToast', { title }) : t('triageBatchHidden', { count }) }}</span>
    <button type="button" :disabled="busy" @click="$emit('undo')">{{ t('triageUndoHide') }}</button>
  </div>
</template>

<style scoped>
.hide-toast { position: fixed; z-index: 35; inset: auto auto 28px 50%; transform: translateX(-50%); width: max-content; max-width: calc(100vw - 32px); display: flex; align-items: center; gap: 12px; padding: 6px 6px 6px 14px; border: 2px solid var(--ink); background: var(--raised); box-shadow: var(--shadow); font-size: 13px; }
.hide-toast.raised { bottom: 84px; }
.hide-toast button { min-height: 44px; padding-inline: 11px; font-weight: 600; white-space: nowrap; border-radius: var(--btn-radius); background: var(--hanko); color: var(--on-hanko); }
@media (max-width: 720px) {
  .hide-toast { bottom: calc(78px + env(safe-area-inset-bottom)); }
  .hide-toast.raised { bottom: calc(136px + env(safe-area-inset-bottom)); }
}
</style>
