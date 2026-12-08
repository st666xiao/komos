<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  CLIENT_SETTING,
  deleteGlobalClientSettings,
  saveGlobalClientSettings,
} from '../../api/clientSettings'
import {
  ThemeApiError,
  deleteBackground,
  uploadBackground,
} from '../../api/themes'
import { t } from '../../i18n'
import {
  BUILTIN_THEME_IDS,
  BUILTIN_THEMES,
  FACTORY_APPEARANCE,
  appearanceState,
  applyStyleSelectionWithSuggestions,
  buildMinimalAppearancePatch,
  cancelAppearancePreview,
  dismissMissingStyle,
  dismissedMissingStyles,
  mergeAppearance,
  previewAppearance,
  type AppearanceConfig,
  type AppearancePatch,
  type BackgroundFit,
  type BackgroundKind,
  type ButtonPreset,
  type DensityPreset,
  type ThemePack,
} from '../../lib/appearance'
import {
  clientSettingsState,
  effectiveSiteAppearance,
  reloadClientSettings,
  reloadGlobalClientSettings,
} from '../../lib/client-settings'
import {
  reloadRoomPreferences,
  roomPreferences,
  saveUserAppearancePreference,
} from '../../lib/room-preferences'
import {
  availableThemePacksMap,
  reloadInstalledThemes,
  setLocalBackgroundUrl,
  themesState,
} from '../../lib/themes'
import { theme as activeColorMode } from '../../styles/theme'

const props = defineProps<{
  scope: 'me' | 'site'
}>()

const MAX_BG_BYTES = 5 * 1024 * 1024

const doneNotice = ref('')
const saveError = ref('')
const savingDraft = ref(false)
const bgError = ref('')
const bgBusy = ref(false)

const actionDialogEl = ref<HTMLDialogElement>()
const modalKind = ref<'uploadBg' | 'reset' | null>(null)
const resetBusy = ref(false)
const bgFileInput = ref<HTMLInputElement>()
const bgPickBtn = ref<HTMLButtonElement>()
const bgDragOver = ref(false)
let lastFocusedBeforeModal: HTMLElement | null = null

function cloneConfig(cfg: AppearanceConfig): AppearanceConfig {
  return {
    style: cfg.style,
    button: cfg.button,
    density: cfg.density,
    background: { ...cfg.background },
  }
}

const sitePatch = computed(() => effectiveSiteAppearance.value)
const userPatch = computed(() => roomPreferences.appearance.value)
const themesMap = computed(() => availableThemePacksMap.value)

const siteEffective = computed(
  () => mergeAppearance(sitePatch.value, {}, themesMap.value).effective,
)
const userEffective = computed(
  () => mergeAppearance(sitePatch.value, userPatch.value, themesMap.value).effective,
)

const currentBase = computed(() =>
  props.scope === 'site' ? siteEffective.value : userEffective.value,
)
const currentBaseline = computed(() =>
  props.scope === 'site' ? FACTORY_APPEARANCE : siteEffective.value,
)

const draft = ref<AppearanceConfig>(cloneConfig(currentBase.value))

const dirtyFields = computed(() => {
  const cur = draft.value
  const base = currentBase.value
  const list: Array<'style' | 'button' | 'density' | 'bg' | 'sheet' | 'fit'> = []
  if (cur.style !== base.style) list.push('style')
  if (cur.button !== base.button) list.push('button')
  if (cur.density !== base.density) list.push('density')
  if (cur.background.kind !== base.background.kind) list.push('bg')
  if (cur.background.sheet !== base.background.sheet) list.push('sheet')
  if (cur.background.fit !== base.background.fit) list.push('fit')
  return list
})

const isDirty = computed(() => dirtyFields.value.length > 0)

// 保存值变了（读取完成、主题包到达、别处改了）：没改过的项跟上，改过的留着。
watch(currentBase, (next, prev) => {
  const cur = draft.value
  const pick = <T>(value: T, before: T, after: T) => (value === before ? after : value)
  draft.value = {
    style: pick(cur.style, prev.style, next.style),
    button: pick(cur.button, prev.button, next.button),
    density: pick(cur.density, prev.density, next.density),
    background: {
      kind: pick(cur.background.kind, prev.background.kind, next.background.kind),
      sheet: pick(cur.background.sheet, prev.background.sheet, next.background.sheet),
      fit: pick(cur.background.fit, prev.background.fit, next.background.fit),
    },
  }
}, { flush: 'sync' })

const loadFailed = computed(() => Boolean(
  (props.scope === 'me' && roomPreferences.loadError.value)
  || themesState.error.value
  || clientSettingsState.failed.value,
))
// 数据都读到之前不能改，免得拿空值去覆盖。
const locked = computed(() =>
  loadFailed.value
  || (props.scope === 'me' && !roomPreferences.ready.value)
  || !themesState.ready.value
  || !clientSettingsState.ready.value,
)

const missingStyleId = computed(() => appearanceState.value.missingStyle)
const showMissingNotice = computed(() => {
  if (props.scope !== 'me') return false
  const id = missingStyleId.value
  return Boolean(id && !dismissedMissingStyles.value.has(id))
})
const missingStyleDisplay = computed(() => {
  const id = missingStyleId.value
  if (!id) return ''
  const item = themesState.themes.value.find(p => p.id === id)
  return item?.name || id
})

const currentMineUrl = computed(() =>
  props.scope === 'site' ? themesState.siteBackgroundUrl.value : themesState.userBackgroundUrl.value,
)

const selectedTheme = computed<ThemePack>(
  () => themesMap.value.get(draft.value.style) ?? BUILTIN_THEMES.genkou,
)

const selectedThemeBgUrl = computed(() => {
  const scheme = activeColorMode.value === 'ink'
    ? selectedTheme.value.dark
    : selectedTheme.value.light
  return scheme.backgroundUrl || selectedTheme.value.light.backgroundUrl || selectedTheme.value.dark.backgroundUrl
})

const hasThemeBg = computed(() => Boolean(selectedTheme.value.light.backgroundUrl || selectedTheme.value.dark.backgroundUrl))
const showBgMore = computed(() => draft.value.background.kind === 'theme' || draft.value.background.kind === 'own')

const builtinNotes = {
  genkou: 'appearanceStyleGenkouNote',
  plain: 'appearanceStylePlainNote',
  slate: 'appearanceStyleSlateNote',
} as const

const styleCards = computed(() => {
  const items: Array<{ id: string; pack: ThemePack; isPack: boolean; note: string }> = []
  for (const id of BUILTIN_THEME_IDS) {
    const pack = BUILTIN_THEMES[id]
    items.push({
      id,
      pack: { ...pack, name: styleName(id) },
      isPack: false,
      note: t(builtinNotes[id]),
    })
  }
  for (const item of themesState.themes.value) {
    if (item.available) {
      items.push({
        id: item.id,
        pack: item,
        isPack: true,
        note: t('appearanceStylePackTag'),
      })
    }
  }
  return items
})

function styleName(id: string): string {
  switch (id) {
    case 'genkou':
      return t('appearanceStyleGenkou')
    case 'plain':
      return t('appearanceStylePlain')
    case 'slate':
      return t('appearanceStyleSlate')
    default:
      return themesMap.value.get(id)?.name ?? id
  }
}

const buttonOptions: Array<{ id: ButtonPreset; label: string }> = [
  { id: 'ink', label: t('appearanceButtonInk') },
  { id: 'thin', label: t('appearanceButtonThin') },
  { id: 'round', label: t('appearanceButtonRound') },
]

const densityOptions: Array<{ id: DensityPreset; label: string; gapPx: number }> = [
  { id: 'tight', label: t('appearanceDensityTight'), gapPx: 3 },
  { id: 'std', label: t('appearanceDensityStd'), gapPx: 6 },
  { id: 'loose', label: t('appearanceDensityLoose'), gapPx: 10 },
]

const fitOptions: Array<{ id: BackgroundFit; label: string }> = [
  { id: 'cover', label: t('appearanceBgFitCover') },
  { id: 'tile', label: t('appearanceBgFitTile') },
]

function labelOfField(key: 'style' | 'button' | 'density' | 'bg' | 'sheet' | 'fit'): string {
  switch (key) {
    case 'style':
      return `${t('appearanceFieldStyle')} ${styleName(draft.value.style)}`
    case 'button':
      return `${t('appearanceFieldButton')} ${buttonOptions.find(o => o.id === draft.value.button)?.label ?? ''}`
    case 'density':
      return `${t('appearanceFieldDensity')} ${densityOptions.find(o => o.id === draft.value.density)?.label ?? ''}`
    case 'bg':
      return `${t('appearanceFieldBg')} ${bgKindLabel(draft.value.background.kind)}`
    case 'sheet':
      return `${t('appearanceFieldSheet')} ${draft.value.background.sheet}%`
    case 'fit':
      return `${t('appearanceFieldFit')} ${draft.value.background.fit === 'tile' ? t('appearanceBgFitTile') : t('appearanceBgFitCover')}`
  }
}

function bgKindLabel(kind: BackgroundKind): string {
  switch (kind) {
    case 'grid':
      return t('appearanceBgGrid')
    case 'plain':
      return t('appearanceBgPlain')
    case 'theme':
      return t('appearanceBgTheme')
    case 'own':
      return t('appearanceBgOwn')
  }
}

const dirtySummaryText = computed(() =>
  t('appearanceSaveBarDesc', {
    items: dirtyFields.value.map(labelOfField).join('、'),
  }),
)

function siteValueLabel(field: 'style' | 'button' | 'density' | 'bg'): string {
  const site = siteEffective.value
  switch (field) {
    case 'style':
      return styleName(site.style)
    case 'button':
      return buttonOptions.find(o => o.id === site.button)?.label ?? site.button
    case 'density':
      return densityOptions.find(o => o.id === site.density)?.label ?? site.density
    case 'bg':
      return bgKindLabel(site.background.kind)
  }
}

function isUserOverridden(field: 'style' | 'button' | 'density' | 'bg'): boolean {
  const u = userPatch.value
  switch (field) {
    case 'style':
      return u.style !== undefined
    case 'button':
      return u.button !== undefined
    case 'density':
      return u.density !== undefined
    case 'bg':
      return Boolean(
        u.background &&
        (u.background.kind !== undefined ||
          u.background.sheet !== undefined ||
          u.background.fit !== undefined),
      )
  }
}

function applyDraftPreview() {
  saveError.value = ''
  doneNotice.value = ''
  bgError.value = ''
  if (!isDirty.value) {
    cancelAppearancePreview()
    return
  }
  previewAppearance(buildDraftPatch(), { scope: props.scope })
}

// 预览和保存用同一份。style 没动就保留原值：引用的包不在时，显示值不是保存值。
function buildDraftPatch(): AppearancePatch {
  const stored = props.scope === 'site' ? sitePatch.value : userPatch.value
  const patch = props.scope === 'site'
    ? buildMinimalAppearancePatch(draft.value, FACTORY_APPEARANCE, {})
    : buildMinimalAppearancePatch(draft.value, siteEffective.value, userPatch.value)
  if (!dirtyFields.value.includes('style')) {
    if (stored.style === undefined) delete patch.style
    else patch.style = stored.style
  }
  return patch
}

function selectStyle(id: string) {
  if (locked.value) return
  draft.value = applyStyleSelectionWithSuggestions(
    draft.value,
    // 从刚试的主题离开就回到保存的样子；离开已保存的主题才回到全站默认。
    currentBase.value.style === draft.value.style ? currentBaseline.value : currentBase.value,
    id,
    themesMap.value,
  )
  applyDraftPreview()
}

function selectButton(btn: ButtonPreset) {
  if (locked.value) return
  draft.value = { ...draft.value, button: btn }
  applyDraftPreview()
}

function selectDensity(density: DensityPreset) {
  if (locked.value) return
  draft.value = { ...draft.value, density }
  applyDraftPreview()
}

function selectBgKind(kind: BackgroundKind) {
  if (locked.value) return
  draft.value = {
    ...draft.value,
    background: { ...draft.value.background, kind },
  }
  applyDraftPreview()
}

function updateSheet(val: number) {
  if (locked.value) return
  const clamped = Math.max(90, Math.min(100, Math.round(val)))
  draft.value = {
    ...draft.value,
    background: { ...draft.value.background, sheet: clamped },
  }
  applyDraftPreview()
}

function selectBgFit(fit: BackgroundFit) {
  if (locked.value) return
  draft.value = {
    ...draft.value,
    background: { ...draft.value.background, fit },
  }
  applyDraftPreview()
}

function undoDraft() {
  cancelAppearancePreview()
  saveError.value = ''
  bgError.value = ''
  draft.value = cloneConfig(currentBase.value)
}

async function saveDraft() {
  if (savingDraft.value || locked.value) return
  savingDraft.value = true
  saveError.value = ''
  try {
    if (props.scope === 'site') {
      const patch = buildDraftPatch()
      if (Object.keys(patch).length === 0) {
        await deleteGlobalClientSettings([CLIENT_SETTING.appearance])
      } else {
        await saveGlobalClientSettings({
          [CLIENT_SETTING.appearance]: {
            value: JSON.stringify(patch),
            allowUnauthorized: true,
          },
        })
      }
      await reloadGlobalClientSettings()
      doneNotice.value = t('appearanceSavedSite')
    } else {
      const patch = buildDraftPatch()
      await saveUserAppearancePreference(Object.keys(patch).length === 0 ? null : patch)
      doneNotice.value = t('appearanceSavedUser')
    }
    cancelAppearancePreview()
    draft.value = cloneConfig(currentBase.value)
  } catch (err) {
    saveError.value = describeApiError(err)
  } finally {
    savingDraft.value = false
  }
}

async function followField(field: 'style' | 'button' | 'density' | 'bg') {
  if (props.scope !== 'me' || savingDraft.value || locked.value) return
  savingDraft.value = true
  saveError.value = ''
  try {
    const next: AppearancePatch = { ...userPatch.value }
    if (field === 'bg') {
      delete next.background
    } else {
      delete next[field]
    }
    await saveUserAppearancePreference(Object.keys(next).length === 0 ? null : next)
    cancelAppearancePreview()
    draft.value = cloneConfig(currentBase.value)
    doneNotice.value = t('appearanceFollowSiteDone')
  } catch (err) {
    saveError.value = describeApiError(err)
  } finally {
    savingDraft.value = false
  }
}

async function retryLoad() {
  await Promise.allSettled([
    ...(props.scope === 'me' ? [reloadRoomPreferences()] : []),
    reloadClientSettings(),
    reloadInstalledThemes(),
  ])
  if (!loadFailed.value) {
    draft.value = cloneConfig(currentBase.value)
  }
}

function handlePackDeleted(packId: string) {
  if (draft.value.style === packId) {
    cancelAppearancePreview()
    draft.value = cloneConfig(currentBase.value)
  }
}

// ===== 通用小弹窗管理（上传背景图 / 恢复默认） =====

async function openActionModal(kind: 'uploadBg' | 'reset') {
  lastFocusedBeforeModal = document.activeElement instanceof HTMLElement ? document.activeElement : null
  modalKind.value = kind
  bgDragOver.value = false
  const dlg = actionDialogEl.value
  if (dlg && !dlg.open) dlg.showModal()
  await nextTick()
  if (kind === 'uploadBg') {
    bgPickBtn.value?.focus()
  } else {
    dlg?.querySelector<HTMLButtonElement>('.acts .btn.ghost')?.focus()
  }
}

async function closeActionModal() {
  if (bgBusy.value || resetBusy.value) return
  const dlg = actionDialogEl.value
  if (dlg?.open) dlg.close()
  modalKind.value = null
  await nextTick()
  lastFocusedBeforeModal?.focus()
  lastFocusedBeforeModal = null
}

function onActionDialogKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    void closeActionModal()
    return
  }
  if (event.key !== 'Tab' || !actionDialogEl.value) return
  const nodes = Array.from(
    actionDialogEl.value.querySelectorAll<HTMLElement>(
      'button:not(:disabled), [href], input:not(:disabled), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter(el => el.offsetParent !== null || el === document.activeElement)
  if (!nodes.length) return
  const first = nodes[0]
  const last = nodes[nodes.length - 1]
  if (event.shiftKey) {
    if (document.activeElement === first || !actionDialogEl.value.contains(document.activeElement)) {
      event.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !actionDialogEl.value.contains(document.activeElement)) {
    event.preventDefault()
    first.focus()
  }
}

async function handleBgFile(file: File | undefined) {
  if (!file || bgBusy.value) return
  bgError.value = ''
  if (file.size > MAX_BG_BYTES) {
    await closeActionModal()
    bgError.value = t('appearanceBgUploadTooBig')
    return
  }
  bgBusy.value = true
  try {
    const res = await uploadBackground(props.scope, file)
    setLocalBackgroundUrl(props.scope, res.url)
    bgBusy.value = false
    await closeActionModal()
    selectBgKind('own')
  } catch (err) {
    bgBusy.value = false
    await closeActionModal()
    if (err instanceof ThemeApiError && err.issues.length > 0) {
      bgError.value = `${t('appearanceBgUploadFailPrefix')}${err.issues[0].expected}`
    } else if (err instanceof ThemeApiError && err.status === 413) {
      bgError.value = t('appearanceBgUploadTooBig')
    } else {
      bgError.value = `${t('appearanceBgUploadFailPrefix')}${describeApiError(err)}`
    }
  }
}

function onBgInputChange(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  void handleBgFile(file)
}

function onBgDrop(event: DragEvent) {
  bgDragOver.value = false
  void handleBgFile(event.dataTransfer?.files?.[0])
}

async function removeOwnBackground() {
  if (bgBusy.value || locked.value) return
  bgBusy.value = true
  bgError.value = ''
  try {
    await deleteBackground(props.scope)
    setLocalBackgroundUrl(props.scope, null)
    if (props.scope === 'site') {
      if (sitePatch.value.background?.kind === 'own') {
        const nextSite: AppearancePatch = {
          ...sitePatch.value,
          background: { ...sitePatch.value.background, kind: 'grid' },
        }
        await saveGlobalClientSettings({
          [CLIENT_SETTING.appearance]: {
            value: JSON.stringify(nextSite),
            allowUnauthorized: true,
          },
        })
        await reloadGlobalClientSettings()
      }
    } else if (userPatch.value.background?.kind === 'own') {
      const nextBg = { ...userPatch.value.background }
      delete nextBg.kind
      const nextUser: AppearancePatch = { ...userPatch.value }
      if (Object.keys(nextBg).length > 0) nextUser.background = nextBg
      else delete nextUser.background
      await saveUserAppearancePreference(Object.keys(nextUser).length === 0 ? null : nextUser)
    }
    if (draft.value.background.kind === 'own') {
      const fallbackKind = props.scope === 'me' && siteEffective.value.background.kind !== 'own'
        ? siteEffective.value.background.kind
        : 'grid'
      draft.value = {
        ...draft.value,
        background: { ...draft.value.background, kind: fallbackKind },
      }
    }
    applyDraftPreview()
    doneNotice.value = t('appearanceBgRemoved')
  } catch (err) {
    bgError.value = describeApiError(err)
  } finally {
    bgBusy.value = false
  }
}

const canReset = computed(() => {
  if (props.scope === 'site') {
    const s = siteEffective.value
    return (
      s.style !== FACTORY_APPEARANCE.style ||
      s.button !== FACTORY_APPEARANCE.button ||
      s.density !== FACTORY_APPEARANCE.density ||
      s.background.kind !== FACTORY_APPEARANCE.background.kind ||
      s.background.sheet !== FACTORY_APPEARANCE.background.sheet ||
      s.background.fit !== FACTORY_APPEARANCE.background.fit
    )
  }
  return Object.keys(userPatch.value).length > 0
})

const resetSummaryText = computed(() => {
  const s = siteEffective.value
  return [
    styleName(s.style),
    buttonOptions.find(o => o.id === s.button)?.label ?? s.button,
    densityOptions.find(o => o.id === s.density)?.label ?? s.density,
    bgKindLabel(s.background.kind),
  ].join('、')
})

async function confirmReset() {
  if (resetBusy.value) return
  resetBusy.value = true
  saveError.value = ''
  try {
    if (props.scope === 'site') {
      await deleteGlobalClientSettings([CLIENT_SETTING.appearance])
      await reloadGlobalClientSettings()
      doneNotice.value = t('appearanceResetSiteDone')
    } else {
      await saveUserAppearancePreference(null)
      doneNotice.value = t('appearanceResetUserDone')
    }
    cancelAppearancePreview()
    draft.value = cloneConfig(currentBase.value)
    resetBusy.value = false
    await closeActionModal()
  } catch (err) {
    resetBusy.value = false
    await closeActionModal()
    saveError.value = describeApiError(err)
  }
}

function onRadioKeydown<T extends string>(
  event: KeyboardEvent,
  options: readonly T[],
  current: T,
  onSelect: (val: T) => void,
) {
  let idx = options.indexOf(current)
  if (idx < 0) idx = 0
  let nextIdx = -1
  if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
    nextIdx = (idx + 1) % options.length
  } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
    nextIdx = (idx - 1 + options.length) % options.length
  } else if (event.key === 'Home') {
    nextIdx = 0
  } else if (event.key === 'End') {
    nextIdx = options.length - 1
  }
  if (nextIdx < 0) return
  event.preventDefault()
  onSelect(options[nextIdx])
  const group = (event.currentTarget as HTMLElement | null)?.closest('[role="radiogroup"]')
  const radios = group ? Array.from(group.querySelectorAll<HTMLElement>('[role="radio"]')) : []
  radios[nextIdx]?.focus()
}

const activeBgWarning = computed(() =>
  !isDirty.value && appearanceState.value.activeBackgroundFailed,
)

onBeforeRouteLeave(() => {
  cancelAppearancePreview()
})

onUnmounted(() => {
  cancelAppearancePreview()
})

defineExpose({
  selectStyle,
  handlePackDeleted,
  draft,
  currentBase,
  sitePatch,
  locked,
})
</script>

<template>
  <div>
    <p v-if="doneNotice" class="note-top ok" role="status">{{ doneNotice }}</p>
    <p v-if="showMissingNotice" class="note-top" role="status">
      <span>{{ t('appearanceDeletedNotice', { name: missingStyleDisplay }) }}</span>
      <button type="button" class="link" @click="dismissMissingStyle(missingStyleId ?? '')">
        {{ t('appearanceAcknowledge') }}
      </button>
    </p>

    <div v-if="loadFailed" class="me-alert" role="alert">
      <span class="notice-stamp" aria-hidden="true">!</span>
      <div>
        <b>{{ t('appearanceLoadFailTitle') }}</b>
        <p>{{ t('appearanceLoadFailDesc') }}</p>
        <button type="button" class="btn sm" style="margin-top:8px" @click="retryLoad">
          {{ t('readerRetry') }}
        </button>
      </div>
    </div>

    <div class="ap" :inert="locked" :style="loadFailed ? { opacity: 0.5 } : undefined">
      <slot name="before-style" />

      <section id="sec-style" class="ap-sec">
        <header>
          <h3>{{ t('appearanceStyleTitle') }}</h3>
          <span v-if="scope === 'me' || $slots['style-header-extra']" class="ap-head-side">
            <span v-if="scope === 'me'" class="meta">
              <template v-if="isUserOverridden('style')">
                {{ t('appearanceCustomPref') }}
                <button type="button" class="g5-inline-reset" @click="followField('style')">
                  {{ t('appearanceFollowSiteBtn') }}
                </button>
              </template>
              <template v-else>{{ t('appearanceFollowSitePrefix', { value: siteValueLabel('style') }) }}</template>
            </span>
            <slot name="style-header-extra" />
          </span>
        </header>
        <div class="styles" role="radiogroup" :aria-label="t('appearanceStyleTitle')">
          <button
            v-for="item in styleCards"
            :key="item.id"
            type="button"
            class="style"
            role="radio"
            :aria-checked="draft.style === item.id"
            :tabindex="draft.style === item.id ? 0 : -1"
            @click="selectStyle(item.id)"
            @keydown="onRadioKeydown($event, styleCards.map(c => c.id), draft.style, selectStyle)"
          >
            <span class="two" aria-hidden="true">
              <span
                v-for="scheme in [item.pack.light, item.pack.dark]"
                :key="scheme.colors.paper"
                class="half"
                :style="{
                  '--p': scheme.colors.paper,
                  '--t': scheme.colors.text,
                  '--d': scheme.colors.dim,
                  '--h': scheme.colors.hanko,
                  '--r2': scheme.colors['raised-2'],
                  '--k': scheme.colors.ink,
                }"
              >
                <i></i><i></i><span class="c"><s></s><s></s></span><u></u>
              </span>
            </span>
            <span class="cap"><b>{{ item.pack.name }}</b><small>{{ item.note }}</small></span>
            <span v-if="currentBase.style === item.id" class="used">
              {{ scope === 'site' ? t('appearanceSiteDefaultBadge') : t('appearanceUsedBadge') }}
            </span>
          </button>
        </div>
      </section>

      <section class="ap-sec prev-wrap" :aria-label="t('appearancePreviewKicker')">
        <div class="prev">
          <span class="kicker">{{ t('appearancePreviewKicker') }}</span>
          <h4>{{ t('appearancePreviewTitle') }}</h4>
          <div class="covers" aria-hidden="true">
            <span class="cv"></span><span class="cv"></span><span class="cv"></span>
          </div>
          <div class="bar" aria-hidden="true"><i></i></div>
          <div class="li">
            <span>{{ t('appearancePreviewItem1') }}</span>
            <span class="meta">{{ t('appearancePreviewMeta1') }}</span>
          </div>
          <div class="li">
            <span>{{ t('appearancePreviewItem2') }}</span>
            <span class="meta">{{ t('appearancePreviewMeta2') }}</span>
          </div>
          <div class="acts" style="margin-top:12px">
            <button type="button" class="btn primary">{{ t('appearancePreviewPrimary') }}</button>
            <button type="button" class="btn">{{ t('appearancePreviewSecondary') }}</button>
          </div>
          <div class="card">{{ t('appearancePreviewCard') }}</div>
          <p class="note">{{ t('appearancePreviewNoteOk') }}</p>
          <p class="note bad">{{ t('appearancePreviewNoteBad') }}</p>
        </div>
      </section>

      <section class="ap-sec">
        <header>
          <h3>{{ t('appearanceButtonTitle') }}</h3>
          <span v-if="scope === 'me'" class="meta">
            <template v-if="isUserOverridden('button')">
              {{ t('appearanceCustomPref') }}
              <button type="button" class="g5-inline-reset" @click="followField('button')">
                {{ t('appearanceFollowSiteBtn') }}
              </button>
            </template>
            <template v-else>{{ t('appearanceFollowSitePrefix', { value: siteValueLabel('button') }) }}</template>
          </span>
        </header>
        <div class="opts" role="radiogroup" :aria-label="t('appearanceButtonTitle')">
          <button
            v-for="item in buttonOptions"
            :key="item.id"
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.button === item.id"
            :tabindex="draft.button === item.id ? 0 : -1"
            @click="selectButton(item.id)"
            @keydown="onRadioKeydown($event, buttonOptions.map(o => o.id), draft.button, selectButton)"
          >
            <span class="smp" :class="item.id" aria-hidden="true">{{ t('appearanceButtonTitle') }}</span>
            <span>{{ item.label }}</span>
          </button>
        </div>
      </section>

      <section class="ap-sec">
        <header>
          <h3>{{ t('appearanceDensityTitle') }}</h3>
          <span v-if="scope === 'me'" class="meta">
            <template v-if="isUserOverridden('density')">
              {{ t('appearanceCustomPref') }}
              <button type="button" class="g5-inline-reset" @click="followField('density')">
                {{ t('appearanceFollowSiteBtn') }}
              </button>
            </template>
            <template v-else>{{ t('appearanceFollowSitePrefix', { value: siteValueLabel('density') }) }}</template>
          </span>
        </header>
        <div class="opts" role="radiogroup" :aria-label="t('appearanceDensityTitle')">
          <button
            v-for="item in densityOptions"
            :key="item.id"
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.density === item.id"
            :tabindex="draft.density === item.id ? 0 : -1"
            @click="selectDensity(item.id)"
            @keydown="onRadioKeydown($event, densityOptions.map(o => o.id), draft.density, selectDensity)"
          >
            <span class="rows" :style="{ gap: `${item.gapPx}px` }" aria-hidden="true"><i></i><i></i><i></i></span>
            <span>{{ item.label }}</span>
          </button>
        </div>
        <p class="why">{{ t('appearanceDensityWhy') }}</p>
      </section>

      <section class="ap-sec">
        <header>
          <h3>{{ t('appearanceBgTitle') }}</h3>
          <span v-if="scope === 'me'" class="meta">
            <template v-if="isUserOverridden('bg')">
              {{ t('appearanceCustomPref') }}
              <button type="button" class="g5-inline-reset" @click="followField('bg')">
                {{ t('appearanceFollowSiteBtn') }}
              </button>
            </template>
            <template v-else>{{ t('appearanceFollowSitePrefix', { value: siteValueLabel('bg') }) }}</template>
          </span>
        </header>
        <div class="opts four" role="radiogroup" :aria-label="t('appearanceBgTitle')">
          <button
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.background.kind === 'grid'"
            :tabindex="draft.background.kind === 'grid' ? 0 : -1"
            @click="selectBgKind('grid')"
            @keydown="onRadioKeydown($event, hasThemeBg ? (currentMineUrl ? ['grid', 'plain', 'theme', 'own'] : ['grid', 'plain', 'theme']) : (currentMineUrl ? ['grid', 'plain', 'own'] : ['grid', 'plain']), draft.background.kind, selectBgKind)"
          >
            <span class="bgs grid" aria-hidden="true"></span>
            <span>{{ t('appearanceBgGrid') }}</span>
          </button>
          <button
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.background.kind === 'plain'"
            :tabindex="draft.background.kind === 'plain' ? 0 : -1"
            @click="selectBgKind('plain')"
            @keydown="onRadioKeydown($event, hasThemeBg ? (currentMineUrl ? ['grid', 'plain', 'theme', 'own'] : ['grid', 'plain', 'theme']) : (currentMineUrl ? ['grid', 'plain', 'own'] : ['grid', 'plain']), draft.background.kind, selectBgKind)"
          >
            <span class="bgs" aria-hidden="true"></span>
            <span>{{ t('appearanceBgPlain') }}</span>
          </button>
          <button
            v-if="hasThemeBg"
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.background.kind === 'theme'"
            :tabindex="draft.background.kind === 'theme' ? 0 : -1"
            @click="selectBgKind('theme')"
            @keydown="onRadioKeydown($event, currentMineUrl ? ['grid', 'plain', 'theme', 'own'] : ['grid', 'plain', 'theme'], draft.background.kind, selectBgKind)"
          >
            <span
              class="bgs img"
              aria-hidden="true"
              :style="selectedThemeBgUrl ? { '--mine': `url('${selectedThemeBgUrl}')` } : undefined"
            ></span>
            <span>{{ t('appearanceBgTheme') }}</span>
          </button>
          <button
            v-if="currentMineUrl"
            type="button"
            class="opt"
            role="radio"
            :aria-checked="draft.background.kind === 'own'"
            :tabindex="draft.background.kind === 'own' ? 0 : -1"
            @click="selectBgKind('own')"
            @keydown="onRadioKeydown($event, hasThemeBg ? ['grid', 'plain', 'theme', 'own'] : ['grid', 'plain', 'own'], draft.background.kind, selectBgKind)"
          >
            <span class="bgs img" aria-hidden="true" :style="{ '--mine': `url('${currentMineUrl}')` }"></span>
            <span>{{ t('appearanceBgOwn') }}</span>
          </button>
          <button
            v-else
            type="button"
            class="opt"
            @click="openActionModal('uploadBg')"
          >
            <span class="bgs add" aria-hidden="true">＋</span>
            <span>{{ t('appearanceBgUpload') }}</span>
          </button>
        </div>

        <p v-if="bgError || activeBgWarning" class="me-error" role="alert">
          {{ bgError || t('appearanceBgLoadFailed') }}
        </p>

        <div v-if="showBgMore" class="bg-more">
          <div class="g5-row">
            <div>
              <b>{{ t('appearanceBgSheetTitle') }}</b>
              <p>{{ t('appearanceBgSheetDesc') }}</p>
            </div>
            <div class="g5-ctl">
              <input
                type="range"
                min="90"
                max="100"
                step="1"
                :value="draft.background.sheet"
                :aria-label="t('appearanceBgSheetTitle')"
                @input="updateSheet(Number(($event.target as HTMLInputElement).value))"
              >
              <span class="meta">{{ draft.background.sheet }}%</span>
            </div>
          </div>
          <div class="g5-row">
            <div><b>{{ t('appearanceBgFitTitle') }}</b></div>
            <div class="g5-ctl seg" role="radiogroup" :aria-label="t('appearanceBgFitTitle')">
              <button
                v-for="item in fitOptions"
                :key="item.id"
                type="button"
                role="radio"
                :aria-checked="draft.background.fit === item.id"
                :tabindex="draft.background.fit === item.id ? 0 : -1"
                @click="selectBgFit(item.id)"
                @keydown="onRadioKeydown($event, ['cover', 'tile'], draft.background.fit, selectBgFit)"
              >{{ item.label }}</button>
            </div>
          </div>
          <div v-if="draft.background.kind === 'own' && currentMineUrl" class="g5-row">
            <div>
              <b>{{ scope === 'site' ? t('appearanceBgSiteMineTitle') : t('appearanceBgMineTitle') }}</b>
              <p>{{ scope === 'site' ? t('appearanceBgMineSiteDesc') : t('appearanceBgMineUserDesc') }}</p>
            </div>
            <div class="g5-ctl">
              <button type="button" class="btn sm" :disabled="bgBusy" @click="openActionModal('uploadBg')">
                {{ t('appearanceBgChange') }}
              </button>
              <button type="button" class="btn sm ghost" :disabled="bgBusy" @click="removeOwnBackground">
                {{ t('appearanceBgRemove') }}
              </button>
            </div>
          </div>
        </div>
        <p class="why">{{ t('appearanceBgWhy') }}</p>
      </section>

      <slot name="after-bg" />

      <section class="ap-sec wide" style="border-bottom:0">
        <div class="acts">
          <button
            type="button"
            class="btn"
            :disabled="!canReset || resetBusy"
            :style="!canReset ? { cursor: 'default' } : undefined"
            @click="openActionModal('reset')"
          >{{ scope === 'site' ? t('appearanceResetSite') : t('appearanceResetUser') }}</button>
        </div>
        <p class="why">
          <template v-if="scope === 'site'">{{ t('appearanceResetSiteWhy') }}</template>
          <template v-else>{{ canReset ? t('appearanceResetUserWhy') : t('appearanceResetNone') }}</template>
        </p>
      </section>
    </div>

    <div v-if="isDirty || saveError" class="sv">
      <span class="txt" :class="{ bad: Boolean(saveError) }" aria-live="polite">
        <template v-if="saveError">
          <b>{{ t('appearanceSaveFailTitle') }}</b>
          {{ t('appearanceSaveFailDesc', { error: saveError }) }}
        </template>
        <template v-else>
          <b>{{ t('appearanceSaveBarTitle') }}</b>
          {{ dirtySummaryText }}
        </template>
      </span>
      <button type="button" class="btn ghost sm" :disabled="savingDraft" @click="undoDraft">
        {{ t('appearanceSaveUndo') }}
      </button>
      <button type="button" class="btn primary sm" :disabled="savingDraft" @click="saveDraft">
        {{ savingDraft ? t('appearanceSaveBusy') : t('appearanceSaveBtn') }}
      </button>
    </div>

    <dialog
      ref="actionDialogEl"
      class="dlg"
      aria-labelledby="ap-action-dlg-title"
      @cancel.prevent="closeActionModal"
      @keydown="onActionDialogKeydown"
    >
      <header>
        <h3 id="ap-action-dlg-title">
          <template v-if="modalKind === 'uploadBg'">{{ t('appearanceBgUploadTitle') }}</template>
          <template v-else-if="modalKind === 'reset'">
            {{ scope === 'site' ? t('appearanceResetSite') : t('appearanceResetUser') }}
          </template>
        </h3>
        <button
          type="button"
          :aria-label="t('appearanceClose')"
          :disabled="bgBusy || resetBusy"
          @click="closeActionModal"
        >×</button>
      </header>

      <div class="bd">
        <template v-if="modalKind === 'uploadBg'">
          <div
            class="drop"
            :class="{ dragover: bgDragOver }"
            @dragover.prevent="bgDragOver = true"
            @dragleave="bgDragOver = false"
            @drop.prevent="onBgDrop"
          >
            <span>{{ t('appearanceBgUploadDrop') }}</span>
            <input
              ref="bgFileInput"
              type="file"
              accept="image/png,image/jpeg,image/webp,.png,.jpg,.jpeg,.webp"
              hidden
              @change="onBgInputChange"
            >
            <button
              ref="bgPickBtn"
              type="button"
              class="btn sm"
              :disabled="bgBusy"
              @click="bgFileInput?.click()"
            >{{ t('appearanceBgUploadPick') }}</button>
          </div>
        </template>

        <template v-else-if="modalKind === 'reset'">
          <p>
            {{
              scope === 'site'
                ? t('appearanceResetSiteConfirm')
                : t('appearanceResetUserConfirm', { summary: resetSummaryText })
            }}
          </p>
          <div class="acts">
            <button type="button" class="btn ghost" :disabled="resetBusy" @click="closeActionModal">
              {{ t('extActionCancel') }}
            </button>
            <button type="button" class="btn danger" :disabled="resetBusy" @click="confirmReset">
              {{ t('appearanceResetConfirmBtn') }}
            </button>
          </div>
        </template>
      </div>
    </dialog>
  </div>
</template>
