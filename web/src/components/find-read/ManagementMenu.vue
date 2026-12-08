<script setup lang="ts">
import { ref } from 'vue'
import { t } from '../../i18n'

defineProps<{ label?: string }>()

const emit = defineEmits<{ opened: [] }>()
const menu = ref<HTMLDetailsElement>()

function close(restoreFocus = false) {
  if (!menu.value?.open) return
  menu.value.open = false
  if (restoreFocus) menu.value.querySelector('summary')?.focus()
}

function onToggle() {
  if (menu.value?.open) emit('opened')
}
</script>

<template>
  <details ref="menu" class="fr-management" @toggle="onToggle" @keydown.esc.stop="close(true)"
    @focusout="event => { if (!menu?.contains(event.relatedTarget as Node | null)) close() }">
    <summary role="button" class="fr-button" :aria-label="label ?? t('managementMenu')">{{ label ?? t('managementMenu') }}</summary>
    <div class="fr-menu"><slot :close="close" /></div>
  </details>
</template>
