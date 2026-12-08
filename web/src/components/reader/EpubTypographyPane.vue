<script setup lang="ts">
import { t } from '../../i18n'
import {
  effectiveFlow,
  epubFontMax,
  epubFontMin,
  type EpubColumns,
  type EpubFlow,
  type EpubReaderSettings,
  type EpubTheme,
} from '../../lib/epub'

const props = withDefaults(defineProps<{
  settings: EpubReaderSettings
  verticalActive?: boolean
  cjkBook?: boolean
  fontFamilies: string[]
  showEpubExtras?: boolean
}>(), {
  verticalActive: false,
  cjkBook: false,
  showEpubExtras: true,
})

const emit = defineEmits<{
  updateSetting: [patch: Partial<EpubReaderSettings>]
  toggleVertical: []
}>()

const flowInfo = () => effectiveFlow(props.settings.flow, props.settings.columns, props.verticalActive)

const themeChoices: { value: EpubTheme; labelKey: 'epubThemeInk' | 'epubThemePaper' | 'epubThemeSepia' | 'epubThemeAuto'; cls: string }[] = [
  { value: 'ink', labelKey: 'epubThemeInk', cls: 'sw ink' },
  { value: 'paper', labelKey: 'epubThemePaper', cls: 'sw paper' },
  { value: 'sepia', labelKey: 'epubThemeSepia', cls: 'sw sepia' },
  { value: 'auto', labelKey: 'epubThemeAuto', cls: '' },
]

const columnChoices: { value: EpubColumns; labelKey: 'epubColsAuto' | 'epubColsSingle' | 'epubColsSpread' }[] = [
  { value: 'auto', labelKey: 'epubColsAuto' },
  { value: 'single', labelKey: 'epubColsSingle' },
  { value: 'spread', labelKey: 'epubColsSpread' },
]

const flowChoices: { value: EpubFlow; labelKey: 'meEpubPaginated' | 'meEpubScroll' }[] = [
  { value: 'paginated', labelKey: 'meEpubPaginated' },
  { value: 'scroll', labelKey: 'meEpubScroll' },
]
const pageTurnChoices = [
  { value: 'tap', labelKey: 'epubTurnTap' },
  { value: 'buttons', labelKey: 'epubTurnButtons' },
  { value: 'both', labelKey: 'epubTurnBoth' },
] as const
const footerChoices = [
  { value: 'chapter', labelKey: 'epubFooterChapter' },
  { value: 'position', labelKey: 'epubFooterPosition' },
] as const
</script>

<template>
  <div>
    <div class="epub-dsec">
      <h3>{{ t('epubThemeLabel') }}</h3>
      <div id="epub-themes" class="epub-opt">
        <button
          v-for="item in themeChoices"
          :key="item.value"
          type="button"
          :class="item.cls"
          :aria-pressed="settings.theme === item.value"
          @click="emit('updateSetting', { theme: item.value })"
        >{{ t(item.labelKey) }}</button>
      </div>
    </div>

    <div class="epub-dsec">
      <h3>{{ t('epubFontLabel') }}</h3>
      <div id="epub-fonts" class="epub-opt epub-fontlist">
        <button
          type="button"
          :aria-pressed="settings.fontFamily === 'serif'"
          style="font-family: var(--serif)"
          @click="emit('updateSetting', { fontFamily: 'serif' })"
        >
          <span>{{ t('epubFontSerifDesc') }}</span>
          <small>{{ t('epubFontSystemTag') }}</small>
        </button>
        <button
          type="button"
          :aria-pressed="settings.fontFamily === 'sans'"
          style="font-family: var(--sans)"
          @click="emit('updateSetting', { fontFamily: 'sans' })"
        >
          <span>{{ t('epubFontSansDesc') }}</span>
          <small>{{ t('epubFontSystemTag') }}</small>
        </button>
        <button
          v-if="showEpubExtras"
          type="button"
          :aria-pressed="settings.fontFamily === 'publisher'"
          @click="emit('updateSetting', { fontFamily: 'publisher' })"
        >
          <span>{{ t('epubFontPublisherDesc') }}</span>
          <small>{{ t('epubFontEmbeddedTag') }}</small>
        </button>
        <button
          v-for="family in fontFamilies"
          :key="family"
          type="button"
          :aria-pressed="settings.fontFamily === family"
          :style="{ fontFamily: family }"
          @click="emit('updateSetting', { fontFamily: family })"
        >
          <span>{{ family }}</span>
          <small>{{ t('epubFontServerTag') }}</small>
        </button>
      </div>
      <p class="epub-dnote">{{ t('epubFontNote') }}</p>
    </div>

    <div class="epub-dsec">
      <h3>{{ t('epubMetricsLabel') }}</h3>
      <label class="epub-slider">
        {{ t('epubFontSize') }}
        <input
          type="range"
          :min="epubFontMin"
          :max="epubFontMax"
          step="1"
          :value="settings.fontSize"
          :aria-label="t('epubFontSize')"
          @input="emit('updateSetting', { fontSize: Number(($event.target as HTMLInputElement).value) })"
        >
        <output>{{ settings.fontSize }}</output>
      </label>
      <label class="epub-slider">
        {{ t('epubLineHeight') }}
        <input
          type="range"
          min="14"
          max="24"
          step="1"
          :value="Math.round(settings.lineHeight * 10)"
          :aria-label="t('epubLineHeight')"
          @input="emit('updateSetting', { lineHeight: Number(($event.target as HTMLInputElement).value) / 10 })"
        >
        <output>{{ settings.lineHeight.toFixed(1) }}</output>
      </label>
      <label class="epub-slider">
        {{ t('epubMargin') }}
        <input
          type="range"
          min="16"
          max="120"
          step="4"
          :value="settings.margin"
          :aria-label="t('epubMargin')"
          @input="emit('updateSetting', { margin: Number(($event.target as HTMLInputElement).value) })"
        >
        <output>{{ settings.margin }}</output>
      </label>
    </div>

    <div class="epub-dsec">
      <h3>{{ t('epubLayoutLabel') }}</h3>
      <div id="epub-layout" class="epub-opt">
        <button
          v-for="col in columnChoices"
          :key="col.value"
          type="button"
          :disabled="flowInfo().columnsDisabled"
          :aria-pressed="!flowInfo().columnsDisabled && settings.columns === col.value"
          @click="emit('updateSetting', { columns: col.value })"
        >{{ t(col.labelKey) }}</button>
      </div>

      <div id="epub-flow" class="epub-opt" style="margin-top: 8px">
        <button
          v-for="fl in flowChoices"
          :key="fl.value"
          type="button"
          :disabled="flowInfo().flowDisabled"
          :aria-pressed="flowInfo().flow === fl.value"
          @click="emit('updateSetting', { flow: fl.value })"
        >{{ t(fl.labelKey) }}</button>
      </div>
      <p v-if="verticalActive" class="epub-lock-note">{{ t('epubVerticalScrollOnly') }}</p>

      <div v-if="showEpubExtras" class="epub-opt" style="margin-top: 8px">
        <button
          v-if="cjkBook"
          type="button"
          :aria-pressed="verticalActive"
          @click="emit('toggleVertical')"
        >{{ t('epubVerticalBtn') }}</button>
        <button
          type="button"
          :aria-pressed="settings.respectPublisherStyles"
          @click="emit('updateSetting', { respectPublisherStyles: !settings.respectPublisherStyles })"
        >{{ t('epubRespectPublisher') }}</button>
      </div>
      <p class="epub-dnote">{{ t('epubTypeNote') }}</p>
    </div>

    <div v-if="showEpubExtras" class="epub-dsec">
      <div class="epub-page-option epub-page-turn-option">
        <h3>{{ t('epubTurnMethod') }}</h3>
        <div class="epub-opt" role="group" :aria-label="t('epubTurnMethod')">
          <button v-for="item in pageTurnChoices" :key="item.value" type="button"
            :aria-pressed="settings.pageTurn === item.value"
            @click="emit('updateSetting', { pageTurn: item.value })">{{ t(item.labelKey) }}</button>
        </div>
      </div>
      <div class="epub-page-option">
        <h3>{{ t('epubFooterDisplay') }}</h3>
        <div class="epub-opt" role="group" :aria-label="t('epubFooterDisplay')">
          <button v-for="item in footerChoices" :key="item.value" type="button"
            :aria-pressed="settings.footerDisplay === item.value"
            @click="emit('updateSetting', { footerDisplay: item.value })">{{ t(item.labelKey) }}</button>
        </div>
      </div>
    </div>
  </div>
</template>
