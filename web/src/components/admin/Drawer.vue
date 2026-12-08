<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { t } from '../../i18n'

defineProps<{ title: string; busy: boolean }>()
const emit = defineEmits<{ close: [] }>()
const dialog = ref<HTMLDialogElement>()
onMounted(() => dialog.value?.showModal())
</script>

<template>
  <dialog ref="dialog" class="admin-drawer" aria-labelledby="admin-drawer-title"
    @cancel.prevent="!busy && emit('close')">
    <header class="admin-drawer-head">
      <h2 id="admin-drawer-title">{{ title }}</h2>
      <button type="button" :aria-label="t('adminClose')" :disabled="busy" @click="emit('close')">×</button>
    </header>
    <slot />
  </dialog>
</template>
