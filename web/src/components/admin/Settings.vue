<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import {
  acknowledgeAnnouncements, announcements, readStartupSettings, rebuildAllThumbnails, updateSettings,
  type Announcement, type ServerSettings, type StartupSettings,
} from '../../api/admin'
import { ApiError, describeApiError } from '../../api/client'
import {
  CLIENT_SETTING,
  readGlobalClientSettings,
  saveGlobalClientSettings,
  settingFlag,
} from '../../api/clientSettings'
import { getEhTagStatus, reloadCreatorProfiles, syncEhTag, type EhTagStatus } from '../../api/creators'
import { getOAuthProviders } from '../../api/oauth'
import { loadNovelFeatures, novelEnabled } from '../../api/novel'
import { t } from '../../i18n'
import { reloadGlobalClientSettings } from '../../lib/client-settings'
import { formatProfileDateTime } from '../../lib/creatorProfiles'
import {
  normalizeContextPath,
  pendingRestartSettings,
  validateContextPath,
} from '../../lib/g5-settings'
import { adminContext } from './context'

const { settings, settingsError, libraries, refreshSettings } = inject(adminContext)!
const editable = [
  'rememberMeDurationDays', 'koboProxy', 'koboPort', 'thumbnailSize', 'taskPoolSize',
  'deleteEmptyCollections', 'deleteEmptyReadLists',
] as const
const draft = ref<Pick<ServerSettings, typeof editable[number]>>()
const portDraft = ref('')
const contextPathDraft = ref('')

const uiLoaded = ref(false)
const uiBaseline = ref({
  oauthHideLogin: false,
  oauthAutoLogin: false,
})
const uiDraft = ref({ ...uiBaseline.value })

const busy = ref(false)
const status = ref('')
const error = ref('')
const providerCount = ref<number>()
const startup = ref<StartupSettings>()
const feed = ref<Announcement[]>()
const feedBusy = ref(false)
const feedError = ref('')
const ehTagStatus = ref<EhTagStatus>()
const ehTagBusy = ref(false)
const reloadBusy = ref(false)
const profileStatus = ref('')
const profileError = ref('')
const request = new AbortController()
onUnmounted(() => request.abort())

async function loadEhTagStatus() {
  try {
    ehTagStatus.value = await getEhTagStatus(request.signal)
  } catch (cause) {
    if (!request.signal.aborted) profileError.value = describeApiError(cause)
  }
}

async function loadGlobalUi() {
  try {
    const globals = await readGlobalClientSettings(request.signal)
    if (request.signal.aborted) return
    uiBaseline.value = {
      oauthHideLogin: settingFlag(globals, CLIENT_SETTING.oauth2HideLogin) ?? false,
      oauthAutoLogin: settingFlag(globals, CLIENT_SETTING.oauth2AutoLogin) ?? false,
    }
    uiDraft.value = { ...uiBaseline.value }
    uiLoaded.value = true
  } catch {
    // Keep defaults if global settings fetch fails transiently.
  }
}

void loadEhTagStatus()
void loadGlobalUi()
void loadNovelFeatures(true)

async function runEhTagSync() {
  if (ehTagBusy.value || reloadBusy.value) return
  ehTagBusy.value = true
  profileStatus.value = ''
  profileError.value = ''
  try {
    const summary = await syncEhTag()
    await loadEhTagStatus()
    profileStatus.value = t('adminEhTagSynced', {
      entries: summary.entriesCount,
      bound: summary.boundProfiles,
    })
  } catch (cause) {
    profileError.value = describeApiError(cause)
    await loadEhTagStatus()
  } finally {
    ehTagBusy.value = false
  }
}

async function runProfilesReload() {
  if (reloadBusy.value || ehTagBusy.value) return
  reloadBusy.value = true
  profileStatus.value = ''
  profileError.value = ''
  try {
    const summary = await reloadCreatorProfiles()
    profileStatus.value = t('adminProfilesReloaded', {
      loaded: summary.loaded,
      skipped: summary.skipped,
    })
  } catch (cause) {
    profileError.value = describeApiError(cause)
  } finally {
    reloadBusy.value = false
  }
}

function syncServerDraft(value: ServerSettings) {
  const {
    rememberMeDurationDays, koboProxy, koboPort, thumbnailSize, taskPoolSize,
    deleteEmptyCollections, deleteEmptyReadLists,
  } = value
  draft.value = {
    rememberMeDurationDays, koboProxy, koboPort, thumbnailSize, taskPoolSize,
    deleteEmptyCollections, deleteEmptyReadLists,
  }
  const port = value.serverPort.databaseSource ?? value.serverPort.effectiveValue ?? value.serverPort.configurationSource
  portDraft.value = port != null ? String(port) : ''
  const ctx = value.serverContextPath.databaseSource ?? value.serverContextPath.effectiveValue ?? value.serverContextPath.configurationSource ?? '/'
  contextPathDraft.value = ctx || '/'
}

watch(settings, value => {
  if (value) syncServerDraft(value)
}, { immediate: true })
void getOAuthProviders(request.signal).then(providers => { providerCount.value = providers.length }, () => {})
void readStartupSettings(request.signal).then(value => { startup.value = value }, () => {})

const writable = computed(() => libraries.value?.filter(row => row.allowFileWrites).map(row => row.name))
const fileWriteState = computed<'loading' | 'off' | 'on' | 'unknown'>(() => {
  if (!settings.value) return settingsError.value ? 'unknown' : 'loading'
  if (settings.value.allowFileWrites === true) return 'on'
  if (settings.value.allowFileWrites === false) return 'off'
  return 'unknown'
})
const fileWriteBadge = computed(() => {
  switch (fileWriteState.value) {
    case 'loading': return t('adminFileWritesBadgeLoading')
    case 'on': return t('adminFileWritesBadgeOn')
    case 'off': return t('adminFileWritesBadgeOff')
    case 'unknown': return t('adminFileWritesBadgeUnknown')
  }
})
const fileWriteTitle = computed(() => {
  switch (fileWriteState.value) {
    case 'loading': return t('adminFileWritesTitleLoading')
    case 'on': return t('adminFileWritesTitleOn')
    case 'off': return t('adminFileWritesTitleOff')
    case 'unknown': return t('adminGlobalUnknown')
  }
})
const fileWriteDesc = computed(() => {
  switch (fileWriteState.value) {
    case 'loading': return t('adminFileWritesDescLoading')
    case 'off': return t('adminFileWritesDescOff')
    case 'unknown': return t('adminFileWritesDescUnknown')
    case 'on':
      if (!writable.value) return t('adminFileWritesDescOnLoading')
      return writable.value.length
        ? t('adminFileWritesDescOnLibs', { libs: writable.value.join('、') })
        : t('adminFileWritesDescOnNone')
  }
})

const sizes = { DEFAULT: 'adminSizeDefault', MEDIUM: 'adminSizeMedium', LARGE: 'adminSizeLarge', XLARGE: 'adminSizeXLarge' } as const

const portReadOnly = computed(() => settings.value?.serverPort.configurationSource !== null)
const contextReadOnly = computed(() => settings.value?.serverContextPath.configurationSource !== null)
const portSourceText = computed(() => {
  const s = settings.value?.serverPort
  if (!s) return ''
  const cur = s.effectiveValue ?? s.configurationSource ?? '—'
  if (s.configurationSource !== null) return `${t('adminCurrentValue', { value: cur })} · ${t('adminSourceConfig')}`
  if (s.databaseSource !== null) return `${t('adminCurrentValue', { value: cur })} · ${t('adminSourceDb')}`
  return t('adminCurrentValue', { value: cur })
})
const contextSourceText = computed(() => {
  const s = settings.value?.serverContextPath
  if (!s) return ''
  const cur = s.effectiveValue || '/'
  if (s.configurationSource !== null) return `${t('adminCurrentValue', { value: cur })} · ${t('adminSourceConfig')}`
  if (s.databaseSource !== null) return `${t('adminCurrentValue', { value: cur })} · ${t('adminSourceDb')}`
  return t('adminCurrentValue', { value: cur })
})
const pendingRestart = computed(() => pendingRestartSettings(settings.value))

function discard() {
  if (settings.value) syncServerDraft(settings.value)
  uiDraft.value = { ...uiBaseline.value }
  status.value = ''
  error.value = ''
}

async function rebuildThumbnails() {
  if (busy.value || !window.confirm(t('adminRebuildThumbnailsConfirm'))) return
  busy.value = true
  error.value = ''
  status.value = ''
  try {
    await rebuildAllThumbnails()
    status.value = t('adminRebuildThumbnailsQueued')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

async function save(renew = false) {
  if (!draft.value || !settings.value) return
  if (renew && !window.confirm(t('adminRenewConfirm'))) return
  busy.value = true
  status.value = ''
  error.value = ''
  try {
    if (renew) {
      await updateSettings({ renewRememberMeKey: true })
      status.value = t('adminRememberRenewed')
      return
    }

    const ctxErr = validateContextPath(contextPathDraft.value)
    if (ctxErr) {
      error.value = ctxErr
      return
    }

    const fields: Record<string, number | boolean | string | null> = {}
    for (const key of editable) {
      const value = draft.value[key]
      if (value !== settings.value[key]) fields[key] = value === '' || value === undefined ? null : value
    }

    if (!portReadOnly.value) {
      const trimmedPort = portDraft.value.trim()
      const currentDbPort = settings.value.serverPort.databaseSource
      if (trimmedPort === '') {
        if (currentDbPort !== null) fields.serverPort = null
      } else {
        const parsed = Number(trimmedPort)
        if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535) {
          error.value = t('apiInvalid')
          return
        }
        if (parsed !== currentDbPort && parsed !== settings.value.serverPort.effectiveValue) {
          fields.serverPort = parsed
        }
      }
    }

    if (!contextReadOnly.value) {
      const normalized = normalizeContextPath(contextPathDraft.value)
      const currentDbCtx = settings.value.serverContextPath.databaseSource || null
      if (normalized !== currentDbCtx) {
        fields.serverContextPath = normalized
      }
    }

    const uiPatch: Record<string, { value: string; allowUnauthorized: boolean }> = {}
    if ((providerCount.value ?? 0) > 0 && (!uiLoaded.value || uiDraft.value.oauthHideLogin !== uiBaseline.value.oauthHideLogin)) {
      uiPatch[CLIENT_SETTING.oauth2HideLogin] = { value: String(uiDraft.value.oauthHideLogin), allowUnauthorized: true }
    }
    if (providerCount.value === 1 && (!uiLoaded.value || uiDraft.value.oauthAutoLogin !== uiBaseline.value.oauthAutoLogin)) {
      uiPatch[CLIENT_SETTING.oauth2AutoLogin] = { value: String(uiDraft.value.oauthAutoLogin), allowUnauthorized: true }
    }

    if (Object.keys(fields).length) await updateSettings(fields)
    if (Object.keys(uiPatch).length) await saveGlobalClientSettings(uiPatch)

    await Promise.all([refreshSettings(), loadGlobalUi(), reloadGlobalClientSettings()])
    status.value = t('adminSaved')
  } catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}

async function loadFeed() {
  feedBusy.value = true
  feedError.value = ''
  try { feed.value = await announcements(request.signal) }
  catch (cause) {
    if (!request.signal.aborted) feedError.value = cause instanceof ApiError && cause.status === 500
      ? t('adminAnnouncementsOffline') : describeApiError(cause)
  } finally { feedBusy.value = false }
}

async function markRead(id: string) {
  feedBusy.value = true
  feedError.value = ''
  try {
    await acknowledgeAnnouncements([id])
    feed.value = feed.value?.map(item => item.id === id ? { ...item, read: true } : item)
  } catch (cause) { feedError.value = describeApiError(cause) }
  finally { feedBusy.value = false }
}
</script>

<template>
  <form @submit.prevent="save()">
    <header class="admin-heading">
      <div>
        <h1>{{ t('adminSettings') }}</h1>
        <p>{{ t('adminSettingsLead') }}</p>
      </div>
    </header>
    <p v-if="status" class="admin-message" role="status">{{ status }}</p>
    <p v-if="error" class="admin-error" role="alert">{{ error }}</p>

    <fieldset v-if="draft && settings" :disabled="busy">
      <section class="admin-block">
        <div class="admin-block-head"><h2>{{ t('adminServerSection') }}</h2></div>
        <div class="g5-setting-row">
          <div>
            <label for="g5-server-port">
              <b>
                {{ t('adminServerPort') }}
                <span class="admin-badge warn">{{ t('adminRestartRequired') }}</span>
                <span class="g5-src">{{ portSourceText }}</span>
              </b>
            </label>
            <p>{{ t('adminServerPortHelp') }}</p>
          </div>
          <div class="g5-setting-ctl">
            <input id="g5-server-port" v-model="portDraft" class="g5-inp" :disabled="portReadOnly">
          </div>
        </div>
        <div class="g5-setting-row">
          <div>
            <label for="g5-server-context">
              <b>
                {{ t('adminServerContextPath') }}
                <span class="admin-badge warn">{{ t('adminRestartRequired') }}</span>
                <span class="g5-src">{{ contextSourceText }}</span>
              </b>
            </label>
            <p>{{ t('adminServerContextPathHelp') }}</p>
          </div>
          <div class="g5-setting-ctl">
            <input id="g5-server-context" v-model="contextPathDraft" class="g5-inp" :disabled="contextReadOnly">
          </div>
        </div>
      </section>

      <section class="admin-block">
        <div class="admin-block-head"><h2>{{ t('adminLoginSecurity') }}</h2></div>
        <div class="admin-setting-grid">
          <label class="admin-setting">{{ t('adminRememberDays') }}<input v-model.number="draft.rememberMeDurationDays" required type="number" min="1" max="24855"></label>
          <div class="admin-setting"><span>{{ t('adminRenewKey') }}</span><button type="button" class="admin-btn small danger" @click="save(true)">{{ t('adminRenewNow') }}</button></div>
          <div class="admin-setting"><span>{{ t('adminOAuth') }}</span><span class="admin-meta">{{ providerCount === undefined ? '—' : t('adminOAuthCount', { count: providerCount }) }}</span></div>
          <div class="admin-setting"><span>{{ t('adminOAuthCreation') }}</span>
            <span v-if="startup" class="admin-badge">{{ t(startup.oauth2AccountCreation ? 'adminOAuthCreationOn' : 'adminOAuthCreationOff') }}</span>
            <span v-else class="admin-meta">—</span></div>
        </div>
        <div class="g5-setting-row">
          <div>
            <b>{{ t('adminOAuthHideLogin') }}</b>
            <p>{{ t('adminOAuthHideLoginHelp') }}</p>
          </div>
          <div class="g5-setting-ctl">
            <button
              type="button"
              role="switch"
              class="g5-sw"
              :class="{ on: uiDraft.oauthHideLogin }"
              :aria-checked="uiDraft.oauthHideLogin"
              :aria-label="t('adminOAuthHideLogin')"
              :disabled="!providerCount"
              @click="uiDraft.oauthHideLogin = !uiDraft.oauthHideLogin"
            />
          </div>
        </div>
        <div class="g5-setting-row">
          <div>
            <b>{{ t('adminOAuthAutoLogin') }}</b>
            <p>{{ t('adminOAuthAutoLoginHelp') }}</p>
          </div>
          <div class="g5-setting-ctl">
            <button
              type="button"
              role="switch"
              class="g5-sw"
              :class="{ on: uiDraft.oauthAutoLogin }"
              :aria-checked="uiDraft.oauthAutoLogin"
              :aria-label="t('adminOAuthAutoLogin')"
              :disabled="providerCount !== 1"
              @click="uiDraft.oauthAutoLogin = !uiDraft.oauthAutoLogin"
            />
          </div>
        </div>
      </section>
    </fieldset>

    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminGlobalFiles') }}</h2></div>
      <div class="state-line">
        <span class="lock" :class="{ on: fileWriteState === 'on' }">{{ fileWriteBadge }}</span>
        <b>{{ fileWriteTitle }}</b>
        <p>{{ fileWriteDesc }}</p>
      </div>
      <details v-if="fileWriteState === 'off' || fileWriteState === 'on'" class="how">
        <summary>{{ fileWriteState === 'on' ? t('adminFileWritesHowClose') : t('adminFileWritesHowOpen') }}</summary>
        <ol v-if="fileWriteState === 'on'">
          <li>{{ t('adminFileWritesCloseStep1Pre') }}<code>KOMGA_RS_ALLOW_FILE_WRITES</code>。</li>
          <li>{{ t('adminFileWritesCloseStep2') }}</li>
        </ol>
        <ol v-else>
          <li>{{ t('adminFileWritesOpenStep1Pre') }}<code>KOMGA_RS_ALLOW_FILE_WRITES=true</code>。</li>
          <li>{{ t('adminFileWritesOpenStep2Pre') }}<code>:ro</code>{{ t('adminFileWritesOpenStep2Post') }}</li>
          <li>{{ t('adminFileWritesOpenStep3') }}</li>
        </ol>
      </details>
    </section>

    <fieldset v-if="draft && settings" :disabled="busy">
      <section class="admin-block">
        <div class="admin-block-head"><h2>{{ t('adminSync') }}</h2></div>
        <div class="admin-setting-grid">
          <label class="admin-setting">{{ t('adminKoboProxy') }}<input v-model="draft.koboProxy" type="checkbox"></label>
          <label class="admin-setting">{{ t('adminKoboPort') }}<input v-model.number="draft.koboPort" type="number" min="1" max="65535"></label>
          <div class="admin-setting"><span>{{ t('adminKepubify') }}</span><span class="admin-meta">{{ settings.kepubifyPath.effectiveValue || t('adminNotConfigured') }}</span></div>
          <div class="admin-setting"><span>{{ t('adminPublicUrl') }}</span><span class="admin-meta">{{ startup ? startup.publicUrl || t('adminNotConfigured') : '—' }}</span></div>
        </div>
      </section>
      <section class="admin-block">
        <div class="admin-block-head"><h2>{{ t('adminPerformance') }}</h2></div>
        <div class="admin-setting-grid">
          <label class="admin-setting">{{ t('adminTaskPool') }}<input v-model.number="draft.taskPoolSize" required type="number" min="1"></label>
          <div class="admin-setting">
            <label for="admin-thumbnail-size">{{ t('adminThumbnailSize') }}</label>
            <select id="admin-thumbnail-size" v-model="draft.thumbnailSize">
              <option v-for="(label, key) in sizes" :key="key" :value="key">{{ t(label) }}</option>
            </select>
            <button type="button" class="admin-btn" @click="rebuildThumbnails">{{ t('adminRebuildThumbnails') }}</button>
          </div>
          <label class="admin-setting">{{ t('adminEmptyCollections') }}<input v-model="draft.deleteEmptyCollections" type="checkbox"></label>
          <label class="admin-setting">{{ t('adminEmptyReadLists') }}<input v-model="draft.deleteEmptyReadLists" type="checkbox"></label>
        </div>
      </section>

      <div class="g5-savebar">
        <span class="admin-meta">
          {{ pendingRestart.length ? t('adminPendingRestart', { count: pendingRestart.length }) : '' }}
        </span>
        <button type="button" class="admin-btn" :disabled="busy" @click="discard">{{ t('adminDiscard') }}</button>
        <button type="submit" class="admin-btn primary" :disabled="busy || !draft">{{ t('adminSave') }}</button>
      </div>
    </fieldset>

    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminCreatorProfilesTitle') }}</h2></div>
      <p v-if="profileStatus" class="admin-message" role="status">{{ profileStatus }}</p>
      <p v-if="profileError" class="admin-error" role="alert">{{ profileError }}</p>
      <div class="admin-setting">
        <div>
          <span>{{ t('adminEhTagStatus') }}</span>
          <small v-if="ehTagStatus" class="admin-meta" style="display:block">
            {{ ehTagStatus.syncedAt
              ? t('adminEhTagMeta', { version: ehTagStatus.version || '—', entries: ehTagStatus.entriesCount, time: formatProfileDateTime(ehTagStatus.syncedAt) })
              : t('adminEhTagNeverSynced') }}
          </small>
          <small v-if="ehTagStatus?.lastError" class="admin-error" style="display:block">
            {{ t('adminEhTagLastError', { error: ehTagStatus.lastError }) }}
          </small>
        </div>
        <button type="button" class="admin-btn small" :disabled="ehTagBusy || reloadBusy" @click="runEhTagSync">
          {{ ehTagBusy ? t('adminEhTagSyncing') : t('adminEhTagSyncNow') }}
        </button>
      </div>
      <div class="admin-setting">
        <span>{{ t('adminProfilesDir') }}</span>
        <button type="button" class="admin-btn small" :disabled="reloadBusy || ehTagBusy" @click="runProfilesReload">
          {{ reloadBusy ? t('adminProfilesReloading') : t('adminProfilesReloadNow') }}
        </button>
      </div>
    </section>
    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminNovelTitle') }}</h2></div>
      <div class="admin-setting">
        <span>{{ novelEnabled ? t('adminNovelEnabled') : t('adminNovelDisabled') }}</span>
      </div>
    </section>
    <section class="admin-block">
      <div class="admin-block-head"><h2>{{ t('adminAnnouncements') }}</h2>
        <button type="button" class="admin-link" :disabled="feedBusy" @click="loadFeed">{{ t('adminLoadAnnouncements') }}</button></div>
      <p v-if="feedError" role="alert" class="admin-error">{{ feedError }}</p>
      <p v-else-if="feedBusy" class="admin-meta">{{ t('opening') }}</p>
      <p v-else-if="feed && !feed.length" class="admin-meta">{{ t('adminNoAnnouncements') }}</p>
      <ul v-else-if="feed" class="admin-feed">
        <li v-for="item in feed" :key="item.id">
          <time class="admin-meta">{{ item.date || '—' }}</time><div><b>{{ item.title }}</b><p v-if="item.content">{{ item.content }}</p>
            <button v-if="!item.read" type="button" class="admin-link" :disabled="feedBusy" @click="markRead(item.id)">{{ t('adminMarkRead') }}</button></div>
        </li>
      </ul>
    </section>
  </form>
</template>
