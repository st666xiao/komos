<script setup lang="ts">
import { t } from '../../i18n'
defineProps<{ message: string }>()
defineEmits<{ done: [] }>()
</script>

<template>
  <div class="edit-bar">
    <span>{{ message }}</span>
    <button type="button" @click="$emit('done')">{{ t('triageDone') }}</button>
  </div>
</template>

<style scoped>
.edit-bar { display: flex; align-items: center; justify-content: space-between; gap: 12px; border: 2px solid var(--hanko); background: var(--raised); box-shadow: var(--shadow-sm); padding: 6px 6px 6px 14px; margin-bottom: 16px; color: var(--dim); font-size: 13px; }
button { min-height: 44px; padding-inline: 18px; background: var(--hanko); color: var(--on-hanko); font-weight: 700; border: var(--btn-w) solid var(--ink); border-radius: var(--btn-radius); flex: none; }
</style>
