<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { describeApiError } from '../../api/client'
import { getFontFamilies } from '../../api/epub'
import { readPreferences, updateComicPreferences, updateEpubPreferences } from '../../api/personal'
import { t } from '../../i18n'
import { epubDefaults, epubSettings, type EpubReaderSettings } from '../../lib/epub'
import { defaults, readerSettings, type ReaderSettings } from '../../lib/reader'
import { currentUser } from '../../router'

const directionLabels = { rtl: 'readerRtl', ltr: 'readerLtr', vertical: 'readerVertical' } as const
const skinLabels = { spine: 'readerSpine', dial: 'readerDial', mast: 'readerMast' } as const
const epubVerticalLabels = { auto: 'meEpubVerticalAuto', on: 'meEpubVerticalOn', off: 'meEpubVerticalOff' } as const
const epubFlowLabels = { paginated: 'meEpubPaginated', scroll: 'meEpubScroll' } as const
const settings = ref<ReaderSettings>(defaults)
const epub = ref<EpubReaderSettings>(epubDefaults)
const fontFamilies = ref<string[]>([])
const coverSolo = computed(() => settings.value.layout === 'spread')
const ready = ref(false)
const saving = ref(false)
const error = ref('')
const controller = new AbortController()
onUnmounted(() => controller.abort())

async function load() {
  error.value = ''
  try {
    const [prefs, families] = await Promise.all([
      readPreferences(controller.signal),
      getFontFamilies(controller.signal).catch(() => []),
    ])
    settings.value = readerSettings(prefs.comicReader)
    epub.value = epubSettings(prefs.epubReader)
    fontFamilies.value = families
    ready.value = true
  } catch (cause) {
    if (!controller.signal.aborted) error.value = describeApiError(cause)
  }
}
void load()

async function save(changes: Partial<ReaderSettings>) {
  const id = currentUser.value?.id
  if (!id || !ready.value || saving.value) return
  saving.value = true
  error.value = ''
  try {
    const updated = await updateComicPreferences(id, () => currentUser.value?.id, changes)
    if (updated) settings.value = updated
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

async function saveEpub(changes: Partial<EpubReaderSettings>) {
  const id = currentUser.value?.id
  if (!id || !ready.value || saving.value) return
  saving.value = true
  error.value = ''
  try {
    const updated = await updateEpubPreferences(id, () => currentUser.value?.id, changes)
    if (updated) epub.value = updated
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meReading') }}</h2>
    <p class="lede">{{ t('meReadingLead') }}</p>
    <div class="block">
      <div class="block-head"><h3>{{ t('meComicReader') }}</h3></div>
      <div class="prefs" :aria-busy="saving || (!ready && !error)">
        <div class="pref">
          <span id="comic-layout">{{ t('meDefaultLayout') }}</span>
          <div class="seg" role="group" aria-labelledby="comic-layout">
            <button type="button" :aria-pressed="settings.layout !== 'single' && settings.direction !== 'strip'" :disabled="!ready || saving"
              @click="save({ layout: settings.layout === 'noCover' ? 'noCover' : 'spread', ...(settings.direction === 'strip' ? { direction: 'ltr' } : {}) })">{{ t('readerSpread') }}</button>
            <button type="button" :aria-pressed="settings.layout === 'single' && settings.direction !== 'strip'" :disabled="!ready || saving"
              @click="save({ layout: 'single', ...(settings.direction === 'strip' ? { direction: 'ltr' } : {}) })">{{ t('readerSingle') }}</button>
            <button type="button" :aria-pressed="settings.direction === 'strip'" :disabled="!ready || saving"
              @click="save({ direction: 'strip' })">{{ t('readerStrip') }}</button>
          </div>
        </div>
        <div class="pref">
          <span id="comic-direction">{{ t('readerDirection') }}<small>{{ t('meDirectionHint') }}</small></span>
          <div class="seg" role="group" aria-labelledby="comic-direction">
            <button v-for="(label, value) in directionLabels" :key="value" type="button" :aria-pressed="settings.direction === value"
              :disabled="!ready || saving" @click="save({ direction: value })">{{ t(label) }}</button>
          </div>
        </div>
        <div class="pref">
          <span id="comic-skin">{{ t('readerSkin') }}</span>
          <div class="seg" role="group" aria-labelledby="comic-skin">
            <button v-for="(label, value) in skinLabels" :key="value" type="button" :aria-pressed="settings.skin === value"
              :disabled="!ready || saving" @click="save({ skin: value })">{{ t(label) }}</button>
          </div>
        </div>
        <div class="pref">
          <span>{{ t('meCoverSolo') }}<small>{{ t('meCoverSoloHint') }}</small></span>
          <button type="button" class="toggle" :aria-label="t('meCoverSolo')" :aria-pressed="coverSolo"
            :disabled="!ready || saving || settings.layout === 'single' || settings.direction === 'strip'"
            @click="save({ layout: coverSolo ? 'noCover' : 'spread' })">{{ t(coverSolo ? 'meOn' : 'meOff') }}</button>
        </div>
      </div>
      <p v-if="error" class="me-error" role="alert">{{ error }}
        <button v-if="!ready" type="button" class="btn sm" @click="load">{{ t('readerRetry') }}</button></p>
    </div>
    <div class="block epub-prefs">
      <div class="block-head"><h3>{{ t('meEpub') }}</h3></div>
      <p class="meta">{{ t('meEpubLead') }}</p>
      <div class="prefs" :aria-busy="saving || (!ready && !error)">
        <div class="pref">
          <span id="epub-font">{{ t('meEpubFont') }}</span>
          <div class="seg" role="group" aria-labelledby="epub-font">
            <button type="button" :aria-pressed="epub.fontFamily === 'serif'" :disabled="!ready || saving"
              @click="saveEpub({ fontFamily: 'serif' })">{{ t('meEpubFontSerif') }}</button>
            <button type="button" :aria-pressed="epub.fontFamily === 'sans'" :disabled="!ready || saving"
              @click="saveEpub({ fontFamily: 'sans' })">{{ t('meEpubFontSans') }}</button>
            <button type="button" :aria-pressed="epub.fontFamily === 'publisher'" :disabled="!ready || saving"
              @click="saveEpub({ fontFamily: 'publisher' })">{{ t('meEpubFontPublisher') }}</button>
            <button v-for="family in fontFamilies" :key="family" type="button" :aria-pressed="epub.fontFamily === family"
              :disabled="!ready || saving" @click="saveEpub({ fontFamily: family })">{{ family }}</button>
          </div>
        </div>
        <div class="pref">
          <label for="me-epub-size">{{ t('meEpubSize') }} · {{ epub.fontSize }}px</label>
          <input id="me-epub-size" type="range" min="14" max="28" step="1" :value="epub.fontSize" :disabled="!ready || saving"
            @change="saveEpub({ fontSize: Number(($event.target as HTMLInputElement).value) })">
        </div>
        <div class="pref">
          <span id="epub-vert">{{ t('meEpubVertical') }}</span>
          <div class="seg" role="group" aria-labelledby="epub-vert">
            <button v-for="(label, value) in epubVerticalLabels" :key="value" type="button" :aria-pressed="epub.vertical === value"
              :disabled="!ready || saving" @click="saveEpub({ vertical: value })">{{ t(label) }}</button>
          </div>
        </div>
        <div class="pref">
          <span id="epub-flow-pref">{{ t('meEpubFlow') }}</span>
          <div class="seg" role="group" aria-labelledby="epub-flow-pref">
            <button v-for="(label, value) in epubFlowLabels" :key="value" type="button" :aria-pressed="epub.flow === value"
              :disabled="!ready || saving" @click="saveEpub({ flow: value })">{{ t(label) }}</button>
          </div>
        </div>
      </div>
    </div>
  </section>
</template>
