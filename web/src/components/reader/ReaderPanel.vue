<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { t } from '../../i18n'
import { stripGaps, type Direction, type ReaderSettings } from '../../lib/reader'

const props = defineProps<{
  panel: 'settings' | 'thumbs' | 'help' | 'manage'; settings: ReaderSettings; direction: Direction
  temporaryDirection: boolean; page: number; total: number; batch: number; frameOnly: boolean
  external?: boolean; listId?: string; download: boolean; admin: boolean; previous: boolean; next: boolean
  thumbnail: (number: number) => string
}>()
const emit = defineEmits<{
  close: []; setting: [key: keyof ReaderSettings, value: ReaderSettings[keyof ReaderSettings]]
  batch: [number]; jump: [number]; download: []; cover: ['books' | 'series' | 'readlists']; book: [number]
}>()
const dialog = ref<HTMLDialogElement>()
const initial = document.activeElement
watch(() => props.panel, async () => {
  await nextTick()
  if (dialog.value && !dialog.value.open) dialog.value.showModal()
  dialog.value?.querySelector<HTMLElement>('header button')?.focus()
}, { immediate: true })
onBeforeUnmount(() => {
  dialog.value?.close()
  if (initial instanceof HTMLElement && initial.isConnected) initial.focus()
})
const heading = computed(() => t({
  settings: 'readerSettings', thumbs: 'readerThumbs', help: 'readerHelp',
  manage: props.admin ? 'readerManage' : 'readerActions',
}[props.panel] as 'readerSettings' | 'readerThumbs' | 'readerHelp' | 'readerManage' | 'readerActions'))
const thumbPages = computed(() => {
  const start = props.batch * props.settings.thumbnails
  return Array.from({ length: Math.min(props.settings.thumbnails, props.total - start) }, (_, index) => start + index + 1)
})
const choices = computed(() => [
  { key: 'skin', label: t('readerSkin'), items: [['mast', t('readerMast')], ['spine', t('readerSpine')], ['dial', t('readerDial')]] },
  { key: 'direction', label: t('readerDirection'), items: [['ltr', t('readerLtr')], ['rtl', t('readerRtl')], ['vertical', t('readerVertical')], ['strip', t('readerStrip')]] },
  ...(props.direction === 'strip' ? [
    { key: 'stripZoom', label: t('readerZoom'), items: [['width', t('readerWidth')], ['original', t('readerOriginal')]] },
    { key: 'gap', label: t('readerGap'), items: stripGaps.map(n => [n, n + ' px']) },
  ] : [
    { key: 'layout', label: t('readerLayout'), items: [['single', t('readerSingle')], ['spread', t('readerSpread')], ['noCover', t('readerNoCover')]] },
    { key: 'zoom', label: t('readerZoom'), items: [['fit', t('readerFit')], ['width', t('readerWidth')], ['shrink', t('readerShrink')], ['height', t('readerHeight')], ['original', t('readerOriginal')]] },
  ]),
  { key: 'background', label: t('readerBackground'), items: [['black', t('readerBlack')], ['gray', t('readerGray')], ['white', t('readerWhite')]] },
] as { key: keyof ReaderSettings; label: string; items: [string | number, string][] }[])
const toggles = [
  { key: 'animation', label: t('readerAnimation') },
  { key: 'gestures', label: t('readerGestures') },
  { key: 'alwaysFullscreen', label: t('readerAlwaysFullscreen') },
] as const

function option(key: keyof ReaderSettings, event: Event) {
  const text = (event.target as HTMLSelectElement).value
  emit('setting', key, key === 'gap' || key === 'thumbnails' ? Number(text) : text as ReaderSettings[typeof key])
}
</script>

<template>
  <dialog ref="dialog" class="reader-panel" :aria-label="heading" @cancel.prevent="emit('close')"
    @click.self="emit('close')">
    <section>
      <header><h2>{{ heading }}</h2><button :aria-label="t('readerClose')" @click="emit('close')">×</button></header>
      <template v-if="panel === 'settings'">
        <label v-for="choice in choices" :key="choice.key">
          <span>{{ choice.label }}</span>
          <select :value="choice.key === 'direction' ? direction : settings[choice.key]" @change="option(choice.key, $event)">
            <option v-for="[value, label] in choice.items" :key="value" :value="value">{{ label }}</option>
          </select>
        </label>
        <p v-if="temporaryDirection">{{ t('readerTemporaryDirectionHint') }}</p>
        <label v-if="direction === 'strip'">{{ t('readerMargin') }} · {{ settings.margin }}%
          <input type="range" min="0" max="40" :value="settings.margin" @change="emit('setting', 'margin', Number(($event.target as HTMLInputElement).value))">
        </label>
        <label v-for="item in toggles" :key="item.key">{{ item.label }}
          <input type="checkbox" :checked="settings[item.key]" @change="emit('setting', item.key, ($event.target as HTMLInputElement).checked)">
        </label>
      </template>
      <template v-else-if="panel === 'thumbs'">
        <label>{{ t('readerThumbCount') }}
          <select :value="settings.thumbnails" @change="option('thumbnails', $event); emit('batch', 0)">
            <option v-for="size in [6, 12, 24, 48]" :key="size">{{ size }}</option>
          </select>
        </label>
        <div class="reader-thumbs">
          <button v-for="number in thumbPages" :key="number" :aria-current="page === number ? 'page' : undefined"
            :aria-label="t('pageLabel', { page: number })" @click="emit('jump', number)">
            <img v-if="!frameOnly" :src="thumbnail(number)" alt="" loading="lazy">
            <span>{{ number }}</span>
          </button>
        </div>
        <footer>
          <button :disabled="batch === 0" :aria-label="t('readerPreviousPage')" @click="emit('batch', batch - 1)">←</button>
          <span>{{ batch + 1 }} / {{ Math.ceil(total / settings.thumbnails) }}</span>
          <button :disabled="(batch + 1) * settings.thumbnails >= total" :aria-label="t('readerNextPage')" @click="emit('batch', batch + 1)">→</button>
        </footer>
      </template>
      <template v-else-if="panel === 'help'">
        <p>{{ t('readerHelpNav') }}</p><p>{{ t('readerHelpJump') }}</p><p>{{ t('readerHelpDirection') }}</p>
        <p>{{ t('readerHelpLayout') }}</p><p>{{ t(external ? 'sourceReaderHelpMenus' : 'readerHelpMenus') }}</p>
      </template>
      <div v-else class="reader-actions">
        <button v-if="previous" @click="emit('book', -1)">{{ t('readerPreviousBook') }}</button>
        <button v-if="next" @click="emit('book', 1)">{{ t('readerNextBook') }}</button>
        <button v-if="download && !frameOnly" @click="emit('download')">{{ t('readerDownload') }}</button>
        <template v-if="admin && !frameOnly">
          <button @click="emit('cover', 'books')">{{ t('readerBookCover') }}</button>
          <button @click="emit('cover', 'series')">{{ t('readerSeriesCover') }}</button>
          <button v-if="listId" @click="emit('cover', 'readlists')">{{ t('readerListCover') }}</button>
        </template>
      </div>
    </section>
  </dialog>
</template>
