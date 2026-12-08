<script setup lang="ts">
import { ref } from 'vue'
import { t } from '../../i18n'
import { copyText } from '../../lib/clipboard'

const props = defineProps<{ value: string; secret?: boolean; label?: string }>()
const result = ref('')
const code = ref<HTMLElement>()

async function copy() {
  const ok = await copyText(props.value, code.value)
  if (ok) {
    result.value = t('meCopied')
    return
  }
  if (code.value) {
    const range = document.createRange()
    range.selectNodeContents(code.value)
    const selection = window.getSelection()
    selection?.removeAllRanges()
    selection?.addRange(range)
  }
  result.value = t('meCopyManually')
}
</script>

<template>
  <div class="copy-line">
    <div class="copy">
      <code ref="code" :data-secret="secret ? '' : undefined">{{ value }}</code>
      <button type="button" @click="copy">{{ label ?? t('meCopy') }}</button>
    </div>
    <span v-if="result" class="meta" role="status">{{ result }}</span>
  </div>
</template>
