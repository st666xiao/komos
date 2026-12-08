<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref } from 'vue'
import { describeApiError } from '../../api/client'
import {
  CLIENT_SETTING,
  deleteGlobalClientSettings,
  readGlobalClientSettings,
  saveGlobalClientSettings,
  settingFlag,
} from '../../api/clientSettings'
import {
  deleteThemePack,
  type InstalledThemeItem,
  type ThemeInstallResult,
} from '../../api/themes'
import { t } from '../../i18n'
import { buildAiRulesPrompt } from '../../lib/ai-theme-rules'
import { cancelAppearancePreview } from '../../lib/appearance'
import { reloadGlobalClientSettings } from '../../lib/client-settings'
import { copyText } from '../../lib/clipboard'
import { type SeriesGroupMode } from '../../lib/g5-settings'
import { reloadInstalledThemes, themesState } from '../../lib/themes'
import aiThemeRules from '../../themes/ai-theme-rules.txt?raw'
import AppearanceEditor from '../me/AppearanceEditor.vue'
import ManualCopyDialog from '../me/ManualCopyDialog.vue'
import ThemeImport from '../me/ThemeImport.vue'

const editorRef = ref<InstanceType<typeof AppearanceEditor>>()
const importOpen = ref(false)
const copyRulesBtn = ref<HTMLButtonElement>()
const rulesCopiedMsg = ref('')
const packNotice = ref('')

const manualOpen = ref(false)
const manualText = ref('')

const deleteDlgEl = ref<HTMLDialogElement>()
const deleteTarget = ref<InstalledThemeItem | null>(null)
const deleteBusy = ref(false)
const deleteError = ref('')
let lastFocusedBeforeDelete: HTMLElement | null = null

const request = new AbortController()
onUnmounted(() => request.abort())

// ===== 主题包列表与操作 =====

const currentSiteStyle = computed(() => editorRef.value?.currentBase.style ?? 'genkou')
const draftSiteStyle = computed(() => editorRef.value?.draft.style ?? 'genkou')
const sitePatch = computed(() => editorRef.value?.sitePatch ?? {})

function formatPackSize(bytes: number): string {
  if (!bytes || bytes < 1024) return `${Math.max(1, bytes)} B`
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function packFeatureText(pack: InstalledThemeItem): string {
  if (!pack.available) return pack.unavailableReason
  const parts: string[] = [t('appearancePackColorsFeature')]
  if (pack.button) parts.push(t('appearanceFieldButton'))
  if (pack.density) parts.push(t('appearanceFieldDensity'))
  const bgCount = Number(Boolean(pack.light.backgroundUrl)) + Number(Boolean(pack.dark.backgroundUrl))
  if (bgCount > 0) parts.push(t('appearancePackBgCount', { count: bgCount }))
  const items = [parts.join('、')]
  if (typeof pack.usedByCount === 'number') {
    items.push(t('appearancePackUsedBy', { count: pack.usedByCount }))
  }
  items.push(formatPackSize(pack.sizeBytes ?? 0))
  if (pack.author) items.push(`${t('appearancePackAuthorPrefix')}${pack.author}`)
  return items.join(' · ')
}

function setSiteDefault(packId: string) {
  editorRef.value?.selectStyle(packId)
  // 保存条在上面的编辑区里，带过去免得看不见。
  void nextTick(() => document.querySelector('.ap-in-admin .sv')?.scrollIntoView({ block: 'center' }))
}

function onPackInstalled(res: ThemeInstallResult) {
  importOpen.value = false
  packNotice.value = res.action === 'install'
    ? t('appearanceImportInstalled', { name: res.theme.name })
    : t('appearanceImportReplaced', { name: res.theme.name, version: res.theme.version })
}

async function copyRulesForAi() {
  rulesCopiedMsg.value = ''
  const text = buildAiRulesPrompt(aiThemeRules, '')
  const ok = await copyText(text, copyRulesBtn.value)
  if (ok) {
    rulesCopiedMsg.value = t('appearanceCopyRulesDone')
    return
  }
  manualText.value = text
  manualOpen.value = true
}

async function openDeleteModal(pack: InstalledThemeItem) {
  lastFocusedBeforeDelete = document.activeElement instanceof HTMLElement ? document.activeElement : null
  deleteTarget.value = pack
  deleteError.value = ''
  const dlg = deleteDlgEl.value
  if (dlg && !dlg.open) dlg.showModal()
  await nextTick()
  dlg?.querySelector<HTMLButtonElement>('.acts .btn.ghost')?.focus()
}

async function closeDeleteModal() {
  if (deleteBusy.value) return
  const dlg = deleteDlgEl.value
  if (dlg?.open) dlg.close()
  deleteTarget.value = null
  deleteError.value = ''
  await nextTick()
  lastFocusedBeforeDelete?.focus()
  lastFocusedBeforeDelete = null
}

function onDeleteKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    void closeDeleteModal()
    return
  }
  if (event.key !== 'Tab' || !deleteDlgEl.value) return
  const nodes = Array.from(
    deleteDlgEl.value.querySelectorAll<HTMLElement>(
      'button:not(:disabled), [href], input:not(:disabled), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter(el => el.offsetParent !== null || el === document.activeElement)
  if (!nodes.length) return
  const first = nodes[0]
  const last = nodes[nodes.length - 1]
  if (event.shiftKey) {
    if (document.activeElement === first || !deleteDlgEl.value.contains(document.activeElement)) {
      event.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !deleteDlgEl.value.contains(document.activeElement)) {
    event.preventDefault()
    first.focus()
  }
}

async function confirmDeletePack() {
  const target = deleteTarget.value
  if (!target || deleteBusy.value) return
  deleteBusy.value = true
  deleteError.value = ''
  try {
    const res = await deleteThemePack(target.id)
    if (res.wasSiteDefault) {
      const nextSite = { ...sitePatch.value }
      delete nextSite.style
      if (Object.keys(nextSite).length === 0) {
        await deleteGlobalClientSettings([CLIENT_SETTING.appearance])
      } else {
        await saveGlobalClientSettings({
          [CLIENT_SETTING.appearance]: {
            value: JSON.stringify(nextSite),
            allowUnauthorized: true,
          },
        })
      }
      await reloadGlobalClientSettings()
    }
    await reloadInstalledThemes()
    if (editorRef.value?.draft.style === target.id) {
      cancelAppearancePreview()
    }
    editorRef.value?.handlePackDeleted(target.id)
    const name = target.name || target.id
    deleteBusy.value = false
    await closeDeleteModal()
    packNotice.value = t('appearanceDeleteDone', { name })
  } catch (err) {
    deleteError.value = describeApiError(err)
    deleteBusy.value = false
  }
}

// ===== 封面与书架（独立保存，不与默认外观保存条混淆） =====

const coversLoaded = ref(false)
const coversBaseline = ref({
  posterStretch: false,
  posterBlurUnread: false,
  seriesGroups: 'none' as SeriesGroupMode,
})
const coversDraft = ref({ ...coversBaseline.value })
const coversBusy = ref(false)
const coversStatus = ref('')
const coversError = ref('')

async function loadCoversSettings() {
  try {
    const globals = await readGlobalClientSettings(request.signal)
    if (request.signal.aborted) return
    const rawGroup = globals[CLIENT_SETTING.seriesGroups]?.value?.toLowerCase()
    const seriesGroups: SeriesGroupMode = rawGroup === 'pinyin' || rawGroup === 'kana' ? rawGroup : 'none'
    coversBaseline.value = {
      posterStretch: settingFlag(globals, CLIENT_SETTING.posterStretch) ?? false,
      posterBlurUnread: settingFlag(globals, CLIENT_SETTING.posterBlurUnread) ?? false,
      seriesGroups,
    }
    coversDraft.value = { ...coversBaseline.value }
    coversLoaded.value = true
  } catch (err) {
    // 没读到就不让改，免得拿默认值盖掉已存的。
    if (!request.signal.aborted) coversError.value = describeApiError(err)
  }
}

function retryCovers() {
  coversError.value = ''
  return loadCoversSettings()
}

void loadCoversSettings()

function discardCovers() {
  coversDraft.value = { ...coversBaseline.value }
  coversStatus.value = ''
  coversError.value = ''
}

async function saveCovers() {
  if (coversBusy.value || !coversLoaded.value) return
  coversStatus.value = ''
  coversError.value = ''

  if (!['none', 'pinyin', 'kana'].includes(coversDraft.value.seriesGroups)) {
    coversError.value = t('apiInvalid')
    return
  }

  const patch: Record<string, { value: string; allowUnauthorized: boolean }> = {}
  if (coversDraft.value.posterStretch !== coversBaseline.value.posterStretch) {
    patch[CLIENT_SETTING.posterStretch] = { value: String(coversDraft.value.posterStretch), allowUnauthorized: false }
  }
  if (coversDraft.value.posterBlurUnread !== coversBaseline.value.posterBlurUnread) {
    patch[CLIENT_SETTING.posterBlurUnread] = { value: String(coversDraft.value.posterBlurUnread), allowUnauthorized: false }
  }
  if (coversDraft.value.seriesGroups !== coversBaseline.value.seriesGroups) {
    patch[CLIENT_SETTING.seriesGroups] = { value: coversDraft.value.seriesGroups, allowUnauthorized: false }
  }

  coversBusy.value = true
  try {
    if (Object.keys(patch).length > 0) {
      await saveGlobalClientSettings(patch)
    }
    await Promise.all([loadCoversSettings(), reloadGlobalClientSettings()])
    coversStatus.value = t('adminSaved')
  } catch (err) {
    coversError.value = describeApiError(err)
  } finally {
    coversBusy.value = false
  }
}
</script>

<template>
  <div>
    <header class="admin-heading">
      <div>
        <h1>{{ t('adminAppearance') }}</h1>
        <p>{{ t('adminAppearanceLead') }}</p>
      </div>
    </header>

    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminAppearanceDefaultSection') }}</h2></div>
      <div class="me-room ap-in-admin">
        <div class="pane">
          <AppearanceEditor ref="editorRef" scope="site" />
        </div>
      </div>
    </section>

    <section class="admin-block">
      <div class="admin-block-head">
        <h2>{{ t('appearancePacksTitle') }}</h2>
        <span v-if="themesState.ready.value" class="admin-meta">
          {{ t('appearancePacksCountMax', { count: themesState.themes.value.length, max: themesState.maxInstalled.value }) }}
        </span>
      </div>

      <div class="me-room ap-in-admin">
        <p v-if="packNotice" class="note-top ok" role="status">{{ packNotice }}</p>
        <div v-if="themesState.ready.value && !themesState.themes.value.length" class="empty">
          <div>
            <b>{{ t('appearancePacksEmptyTitle') }}</b>
            <p>{{ t('appearancePacksEmptyAdmin') }}</p>
          </div>
        </div>

        <ul v-else class="packs">
          <li v-for="pack in themesState.themes.value" :key="pack.id" class="pack">
            <div>
              <b>{{ pack.name || pack.id }}</b>
              <span v-if="pack.version" class="badge">{{ pack.version }}</span>
              <span v-if="!pack.available" class="badge bad">{{ t('appearanceUnavailableBadge') }}</span>
              <span v-else-if="currentSiteStyle === pack.id" class="badge ok">{{ t('appearanceSiteDefaultBadge') }}</span>
              <span v-else-if="draftSiteStyle === pack.id" class="badge warn">{{ t('appearancePreviewingBadge') }}</span>
              <p>{{ packFeatureText(pack) }}</p>
            </div>
            <div class="acts">
              <button
                v-if="pack.available && currentSiteStyle !== pack.id && draftSiteStyle !== pack.id"
                type="button"
                class="btn sm ghost"
                :disabled="editorRef?.locked"
                @click="setSiteDefault(pack.id)"
              >{{ t('appearancePackSetDefault') }}</button>
              <button
                type="button"
                class="btn sm danger"
                @click="openDeleteModal(pack)"
              >{{ t('appearancePackDelete') }}</button>
            </div>
          </li>
        </ul>

        <div class="acts" style="margin-top:12px">
          <button type="button" class="btn" @click="importOpen = true">
            {{ t('appearancePackImport') }}
          </button>
          <button ref="copyRulesBtn" type="button" class="btn ghost" @click="copyRulesForAi">
            {{ t('appearanceCopyRulesAi') }}
          </button>
        </div>
        <p
          id="rmsg"
          class="why"
          :class="{ okmsg: Boolean(rulesCopiedMsg) }"
          :role="rulesCopiedMsg ? 'status' : undefined"
        >{{ rulesCopiedMsg || t('appearanceCopyRulesHint') }}</p>

        <ThemeImport
          :open="importOpen"
          @close="importOpen = false"
          @installed="onPackInstalled"
        />

        <ManualCopyDialog
          :open="manualOpen"
          :title="t('appearanceManualRulesTitle')"
          :text="manualText"
          @close="manualOpen = false"
        />

        <dialog
          ref="deleteDlgEl"
          class="dlg"
          aria-labelledby="admin-pack-delete-title"
          @cancel.prevent="closeDeleteModal"
          @keydown="onDeleteKeydown"
        >
          <header>
            <h3 id="admin-pack-delete-title">{{ t('appearanceDeleteTitle') }}</h3>
            <button
              type="button"
              :aria-label="t('appearanceClose')"
              :disabled="deleteBusy"
              @click="closeDeleteModal"
            >×</button>
          </header>
          <div v-if="deleteTarget" class="bd">
            <div v-if="deleteError" class="fail" role="alert">
              <b>{{ t('appearanceDeleteFailTitle') }}</b>
              <p>{{ t('appearanceDeleteFailDesc', { error: deleteError }) }}</p>
            </div>
            <p>{{ t('appearanceDeleteConfirm', { name: deleteTarget.name || deleteTarget.id, version: deleteTarget.version ?? '' }) }}</p>
            <p v-if="sitePatch.style === deleteTarget.id" class="info">{{ t('appearanceDeleteSiteDefault') }}</p>
            <p v-if="(deleteTarget.usedByCount ?? 0) > 0" class="info">
              {{ t('appearanceDeleteUsedBy', { count: deleteTarget.usedByCount ?? 0 }) }}
            </p>
            <p v-else class="info">{{ t('appearanceDeleteUnused') }}</p>
            <div class="acts">
              <button type="button" class="btn ghost" :disabled="deleteBusy" @click="closeDeleteModal">
                {{ t('extActionCancel') }}
              </button>
              <button type="button" class="btn danger" :disabled="deleteBusy" @click="confirmDeletePack">
                {{ t('appearancePackDelete') }}
              </button>
            </div>
          </div>
        </dialog>
      </div>
    </section>

    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminAppearanceCoversSection') }}</h2></div>
      <form @submit.prevent="saveCovers">
        <fieldset :disabled="coversBusy || !coversLoaded">
          <div class="g5-setting-row">
            <div>
              <b>{{ t('adminGlobalStretch') }}</b>
              <p>{{ t('adminGlobalStretchHelp') }}</p>
            </div>
            <div class="g5-setting-ctl">
              <button
                type="button"
                role="switch"
                class="g5-sw"
                :class="{ on: coversDraft.posterStretch }"
                :aria-checked="coversDraft.posterStretch"
                :aria-label="t('adminGlobalStretch')"
                @click="coversDraft.posterStretch = !coversDraft.posterStretch; coversStatus = ''"
              />
            </div>
          </div>
          <div class="g5-setting-row">
            <div>
              <b>{{ t('adminGlobalBlur') }}</b>
              <p>{{ t('adminGlobalBlurHelp') }}</p>
            </div>
            <div class="g5-setting-ctl">
              <button
                type="button"
                role="switch"
                class="g5-sw"
                :class="{ on: coversDraft.posterBlurUnread }"
                :aria-checked="coversDraft.posterBlurUnread"
                :aria-label="t('adminGlobalBlur')"
                @click="coversDraft.posterBlurUnread = !coversDraft.posterBlurUnread; coversStatus = ''"
              />
            </div>
          </div>
          <div class="g5-setting-row">
            <div>
              <label for="g5-series-groups"><b>{{ t('adminSeriesGroups') }}</b></label>
              <p>{{ t('adminSeriesGroupsHelp') }}</p>
            </div>
            <div class="g5-setting-ctl">
              <select id="g5-series-groups" v-model="coversDraft.seriesGroups" @change="coversStatus = ''">
                <option value="none">{{ t('adminSeriesGroupNone') }}</option>
                <option value="pinyin">{{ t('adminSeriesGroupPinyin') }}</option>
                <option value="kana">{{ t('adminSeriesGroupKana') }}</option>
              </select>
            </div>
          </div>
          <div class="g5-savebar">
            <span class="admin-meta" />
            <button type="button" class="admin-btn" :disabled="coversBusy" @click="discardCovers">
              {{ t('adminDiscard') }}
            </button>
            <button type="submit" class="admin-btn primary" :disabled="coversBusy">
              {{ t('adminSave') }}
            </button>
          </div>
        </fieldset>
        <p v-if="coversStatus" class="admin-message" role="status">{{ coversStatus }}</p>
        <p v-if="coversError" class="admin-error" role="alert">{{ coversError }}
          <button v-if="!coversLoaded" type="button" class="admin-link" @click="retryCovers">{{ t('readerRetry') }}</button></p>
      </form>
    </section>
  </div>
</template>
