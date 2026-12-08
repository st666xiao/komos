<script setup lang="ts">
import { ref } from 'vue'
import { t } from '../../i18n'
import { highlightColors, type HighlightColor } from '../../lib/epub'

defineProps<{
  left: number
  top: number
}>()

const emit = defineEmits<{
  highlight: [color: HighlightColor, note: string]
  copy: []
  search: []
}>()

const writingNote = ref(false)
const noteText = ref('')

const colorLabels: Record<HighlightColor, 'epubColorRed' | 'epubColorGold' | 'epubColorGreen' | 'epubColorBlue'> = {
  red: 'epubColorRed',
  gold: 'epubColorGold',
  green: 'epubColorGreen',
  blue: 'epubColorBlue',
}

function submitNote() {
  emit('highlight', 'gold', noteText.value.trim())
  noteText.value = ''
  writingNote.value = false
}
</script>

<template>
  <div class="epub-selbar" :style="{ left: left + 'px', top: top + 'px' }" @pointerdown.stop @click.stop>
    <template v-if="!writingNote">
      <button
        v-for="color in highlightColors"
        :key="color"
        type="button"
        class="epub-sel-swatch"
        :data-color="color"
        :aria-label="t(colorLabels[color])"
        @click="emit('highlight', color, '')"
      >{{ t(colorLabels[color]) }}</button>
      <button type="button" @click="writingNote = true">{{ t('epubSelNote') }}</button>
      <button type="button" @click="emit('copy')">{{ t('epubSelCopy') }}</button>
      <button type="button" @click="emit('search')">{{ t('epubSelSearch') }}</button>
    </template>
    <form v-else class="epub-sel-note" @submit.prevent="submitNote">
      <input v-model="noteText" type="text" maxlength="600" :placeholder="t('epubNotePlaceholder')" :aria-label="t('epubSelNote')">
      <button type="submit">{{ t('save') }}</button>
      <button type="button" @click="writingNote = false">{{ t('cancel') }}</button>
    </form>
  </div>
</template>
