<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { t } from '../../i18n'

const props = defineProps<{
  open: boolean
  title: string
  hint?: string
  text: string
}>()

const emit = defineEmits<{
  close: []
}>()

const dialogEl = ref<HTMLDialogElement>()
const textareaEl = ref<HTMLTextAreaElement>()
let lastFocusedBeforeOpen: HTMLElement | null = null

watch(() => props.open, async isOpen => {
  const dlg = dialogEl.value
  if (!dlg) return
  if (isOpen) {
    lastFocusedBeforeOpen = document.activeElement instanceof HTMLElement ? document.activeElement : null
    if (!dlg.open) dlg.showModal()
    await nextTick()
    if (textareaEl.value) {
      textareaEl.value.focus()
      textareaEl.value.select()
    }
  } else {
    if (dlg.open) dlg.close()
    await nextTick()
    lastFocusedBeforeOpen?.focus()
    lastFocusedBeforeOpen = null
  }
})

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    emit('close')
    return
  }
  if (event.key !== 'Tab' || !dialogEl.value) return
  const nodes = Array.from(
    dialogEl.value.querySelectorAll<HTMLElement>(
      'button:not(:disabled), [href], input:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter(el => el.offsetParent !== null || el === document.activeElement)
  if (!nodes.length) return
  const first = nodes[0]
  const last = nodes[nodes.length - 1]
  if (event.shiftKey) {
    if (document.activeElement === first || !dialogEl.value.contains(document.activeElement)) {
      event.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !dialogEl.value.contains(document.activeElement)) {
    event.preventDefault()
    first.focus()
  }
}
</script>

<template>
  <dialog
    ref="dialogEl"
    class="dlg"
    aria-labelledby="manual-copy-dlg-title"
    @cancel.prevent="emit('close')"
    @keydown="onKeydown"
  >
    <header>
      <h3 id="manual-copy-dlg-title">{{ title }}</h3>
      <button type="button" :aria-label="t('appearanceClose')" @click="emit('close')">×</button>
    </header>
    <div class="bd">
      <p>{{ hint || t('appearanceManualCopyHint') }}</p>
      <textarea
        ref="textareaEl"
        readonly
        :value="text"
        :aria-label="title"
      />
      <div class="acts">
        <button type="button" class="btn sm" @click="emit('close')">{{ t('appearanceClose') }}</button>
      </div>
    </div>
  </dialog>
</template>
