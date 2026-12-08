<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { t } from '../../i18n'
import type { Layout } from '../../lib/reader'

const props = defineProps<{
  skin: 'mast' | 'spine' | 'dial'; title: string; subtitle: string; page: number; total: number; percent: number
  rtl: boolean; incognito: boolean; pinned: boolean; canPin: boolean; pinPending: boolean; fullscreen: boolean
  sourceLabel?: string; nextChapter?: boolean
  admin: boolean; actions: boolean; layout: Layout; strip: boolean; chapters: { page: number; title: string }[]
}>()
const emit = defineEmits<{
  close: []; nextChapter: []; pin: []; fullscreen: []; panel: ['settings' | 'thumbs' | 'help' | 'manage']
  jump: [number]; turn: [number]; layout: [Layout]; strip: []
}>()

const stamp = computed(() => String(props.page).padStart(3, '0'))
const previewPage = ref<number>()
const rulerPage = computed(() => previewPage.value ?? props.page)
const editingPage = ref(false)
const enteredPage = ref<number>()
const pageInput = ref<HTMLInputElement>()
const pageBadge = ref<HTMLButtonElement>()

async function openPageJump() {
  enteredPage.value = props.page
  editingPage.value = true
  await nextTick()
  pageInput.value?.focus()
  pageInput.value?.select()
}

async function closePageJump() {
  editingPage.value = false
  await nextTick()
  pageBadge.value?.focus()
}

function jumpToPage() {
  const page = Number(enteredPage.value)
  if (!Number.isSafeInteger(page) || page < 1 || page > props.total) return
  emit('jump', page)
  void closePageJump()
}

function commitRuler(event: Event) {
  previewPage.value = undefined
  emit('jump', Number((event.target as HTMLInputElement).value))
}

const date = new Date().toLocaleDateString('sv-SE').replaceAll('-', '.')
const tools = computed(() => [
  { glyph: '双', label: t('readerSpread'), pressed: !props.strip && props.layout === 'spread', act: () => emit('layout', 'spread') },
  { glyph: '单', label: t('readerSingle'), pressed: !props.strip && props.layout === 'single', act: () => emit('layout', 'single') },
  { glyph: '条', label: t('readerStrip'), pressed: props.strip, act: () => emit('strip') },
  ...(props.canPin ? [{ glyph: props.pinned ? '藏' : '＋', label: t(props.pinned ? 'readerUnpin' : 'readerPin'), pressed: props.pinned, act: () => emit('pin'), disabled: props.pinPending, stamp: true }] : []),
  ...(props.sourceLabel ? [] : [{ glyph: '▦', label: t('readerThumbs'), act: () => emit('panel', 'thumbs') }]),
  { glyph: '⚙', label: t('readerSettings'), act: () => emit('panel', 'settings') },
])
</script>

<template>
  <header class="reader-header" :class="'reader-header-' + skin">
    <div v-if="skin === 'mast'" class="reader-edition">
      <span>{{ sourceLabel || (t('readerRoom') + ' · ' + date) }}</span>
      <span v-if="incognito">{{ t('readerIncognito') }}</span>
    </div>
    <p v-else-if="sourceLabel" class="reader-edition">{{ sourceLabel }}</p>
    <div class="reader-title">
      <button class="reader-back" :aria-label="t('readerBack')" @click="emit('close')">←</button>
      <h1>{{ title }}</h1><small v-if="subtitle !== title">{{ subtitle }}</small>
      <small v-if="incognito && skin !== 'mast'">{{ t('readerIncognito') }}</small>
      <div v-if="skin === 'mast'" class="reader-tools">
        <button v-for="(item, index) in tools" :key="index" :aria-label="item.label" :title="item.label"
          :aria-pressed="item.pressed" :disabled="item.disabled" :class="{ 'reader-mark': item.stamp }" @click="item.act">
          <span :class="{ 'reader-stamp': item.stamp }">{{ item.glyph }}</span><span class="reader-tool-label">{{ item.label }}</span>
        </button>
      </div>
    </div>
  </header>
  <div v-if="skin === 'dial'" class="reader-dial" :style="{ '--arc': percent + '%' }">
    <button type="button" class="reader-dial-core" :aria-label="t('readerJumpPage')" @click="openPageJump">
      <b>{{ stamp }}</b><small>/ {{ total }} · {{ percent }}%</small>
    </button>
    <button v-for="(item, index) in tools" :key="index" :aria-label="item.label" :title="item.label"
      :aria-pressed="item.pressed" :disabled="item.disabled" :class="{ 'reader-mark': item.stamp }"
      :style="{ '--angle': (185 + index * 17) + 'deg' }" @click="item.act">{{ item.glyph }}</button>
  </div>
  <div class="reader-scale" :class="'reader-scale-' + skin">
    <div v-if="skin === 'spine'" class="reader-tools">
      <button v-for="(item, index) in tools" :key="index" :aria-label="item.label" :title="item.label"
        :aria-pressed="item.pressed" :disabled="item.disabled" :class="{ 'reader-mark': item.stamp }" @click="item.act">{{ item.glyph }}</button>
    </div>
    <div class="reader-ruler" :dir="rtl ? 'rtl' : 'ltr'" :style="{ '--cursor': (total === 1 ? 0 : (rulerPage - 1) / (total - 1) * 100) + '%' }">
      <div class="reader-cursor"><b>{{ String(rulerPage).padStart(3, '0') }}</b></div>
      <button v-for="chapter in chapters" :key="chapter.page + chapter.title" class="reader-chapter"
        :style="{ insetInlineStart: ((chapter.page - 1) / Math.max(1, total - 1) * 100) + '%' }" @click="emit('jump', chapter.page)">
        {{ chapter.title }}
      </button>
      <input type="range" min="1" :max="total" :value="rulerPage" :aria-label="t('readerPosition')"
        @input="previewPage = Number(($event.target as HTMLInputElement).value)" @change="commitRuler"
        @pointercancel="previewPage = undefined">
    </div>
    <div class="reader-scale-footer">
      <button :aria-label="t('readerPreviousPage')" @click="emit('turn', -1)">{{ rtl ? '→' : '←' }}</button>
      <button :aria-label="t('readerFirstPage')" @click="emit('jump', 1)">001</button>
      <form v-if="editingPage" class="reader-page-jump" @submit.prevent="jumpToPage" @keydown.esc.stop.prevent="closePageJump">
        <input ref="pageInput" v-model.number="enteredPage" type="number" inputmode="numeric" required
          min="1" :max="total" :aria-label="t('readerPageNumber')">
      </form>
      <button v-else ref="pageBadge" class="reader-page-label" :aria-label="skin === 'dial' ? t('readerPageNumber') : t('readerJumpPage')"
        @click="openPageJump">{{ page }} / {{ total }} · {{ percent }}% <small>· {{ t('readerRemaining', { pages: total - page }) }}</small></button>
      <button :aria-label="t('readerLastPage')" @click="emit('jump', total)">{{ total }}</button>
      <button :aria-label="t('readerNextPage')" @click="emit('turn', 1)">{{ rtl ? '←' : '→' }}</button>
      <button :aria-label="t(fullscreen ? 'readerExitFullscreen' : 'readerFullscreen')" :aria-pressed="fullscreen" @click="emit('fullscreen')">{{ fullscreen ? '▣' : '⛶' }}</button>
      <button :aria-label="t('readerHelp')" @click="emit('panel', 'help')">?</button>
      <button v-if="actions" :aria-label="t(admin ? 'readerManage' : 'readerActions')" @click="emit('panel', 'manage')">⋯</button>
    </div>
    <button v-if="nextChapter" type="button" class="reader-next-chapter" @click="emit('nextChapter')">{{ t('sourceNextChapter') }} →</button>
  </div>
</template>
