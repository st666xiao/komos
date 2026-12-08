<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { t } from '../../i18n'

defineProps<{
  title?: string
  items: string[]
}>()

const emit = defineEmits<{ close: [] }>()
const dialog = ref<HTMLDialogElement>()
const initial = document.activeElement

onMounted(async () => {
  await nextTick()
  if (dialog.value && !dialog.value.open) dialog.value.showModal()
  dialog.value?.querySelector<HTMLElement>('header button')?.focus()
})

onBeforeUnmount(() => {
  dialog.value?.close()
  if (initial instanceof HTMLElement && initial.isConnected) initial.focus()
})
</script>

<template>
  <dialog ref="dialog" class="reader-panel" :aria-label="title || t('readerHelp')" @cancel.prevent="emit('close')" @click.self="emit('close')">
    <section>
      <header>
        <h2>{{ title || t('readerHelp') }}</h2>
        <button type="button" :aria-label="t('readerClose')" @click="emit('close')">×</button>
      </header>
      <p v-for="line in items" :key="line">{{ line }}</p>
    </section>
  </dialog>
</template>
