<script setup lang="ts">
import { computed, inject, ref } from 'vue'
import { deleteLibrary, saveLibrary, setLibraryWrites, submitLibraryJob, type ManagedLibrary } from '../../api/admin'
import { describeApiError } from '../../api/client'
import { setLibraryKind, type LibraryKind } from '../../api/doujin'
import { t } from '../../i18n'
import FolderPicker from '../setup/FolderPicker.vue'
import { adminContext, writesUnavailable } from './context'
import Drawer from './Drawer.vue'

const props = defineProps<{ library?: ManagedLibrary }>()
const emit = defineEmits<{ close: []; saved: [scanned: string | null] }>()
const { settings, refreshLibraries } = inject(adminContext)!
const tabs = { basic: 'adminBasic', scan: 'adminScan', metadata: 'adminMetadataSources', files: 'adminFiles' } as const
const tab = ref<keyof typeof tabs>('basic')
const scanOptions = {
  scanCbx: 'adminScanCbx', scanPdf: 'adminScanPdf', scanEpub: 'adminScanEpub',
  hashPages: 'adminHashPages', hashKoreader: 'adminHashKOReader', scanOnStartup: 'adminScanStartup',
  scanForceModifiedTime: 'adminScanForceModifiedTime',
} as const
const metadataOptions = {
  importComicInfoBook: 'adminComicInfoBooks', importComicInfoSeries: 'adminComicInfoSeries',
  importComicInfoCollection: 'adminComicInfoCollections', importComicInfoReadList: 'adminComicInfoReadLists',
  importComicInfoSeriesAppendVolume: 'adminComicInfoVolumes', importEpubBook: 'adminEpubBook',
  importEpubSeries: 'adminEpubSeries', importMylarSeries: 'adminMylar', importBarcodeIsbn: 'adminIsbn', importLocalArtwork: 'adminLocalArt',
} as const
const covers = {
  FIRST: 'adminCoverFirst', LAST: 'adminCoverLast', FIRST_UNREAD_OR_FIRST: 'adminCoverUnread',
  FIRST_UNREAD_OR_LAST: 'adminCoverUnreadLast',
} as const
const intervals = {
  DISABLED: 'adminOff', HOURLY: 'adminHourly', EVERY_6H: 'adminEvery6h',
  EVERY_12H: 'adminEvery12h', DAILY: 'adminDaily', WEEKLY: 'adminWeekly',
} as const
const draft = ref<ManagedLibrary>(props.library ? { ...props.library } : {
  id: '', name: '', root: '', unavailable: false, allowFileWrites: false, lastScanAt: null, lastScanStatus: null, seriesCover: 'FIRST',
  scanCbx: true, scanPdf: true, scanEpub: true, hashPages: false, hashKoreader: false, scanOnStartup: false,
  scanRequireMarker: false, emptyTrashAfterScan: false,
  scanInterval: 'EVERY_6H', oneshotsDirectory: null, importComicInfoBook: true, importComicInfoSeries: true,
  importComicInfoCollection: true, importComicInfoReadList: true, importComicInfoSeriesAppendVolume: true,
  importEpubBook: true, importEpubSeries: true, importMylarSeries: true, importBarcodeIsbn: true,
  importLocalArtwork: true, repairExtensions: false, convertToCbz: false,
  rrKind: 'auto', resolvedKind: 'normal',
})
const libraryKind = ref<LibraryKind>(props.library?.rrKind ?? 'auto')
const scanExclusions = ref(props.library?.scanDirectoryExclusions?.join('\n') ?? '')
const kindSummary = computed(() => {
  const lib = props.library
  if (!lib) return '新建后按书库内文件名特征自动判断，也可以手动指定。'
  const resolved = lib.resolvedKind === 'doujin' ? '同人志 / 本子' : '普通漫画'
  const ev = lib.kindEvidence
  if (libraryKind.value === 'auto' && ev) {
    if (ev.totalBooks === 0) return `自动判断：${resolved}（当前书库为空）`
    const pct = Math.round(ev.ratio * 100)
    return `自动判断：${resolved}（命中 ${ev.matchedBooks}/${ev.totalBooks} 本，${pct}%）`
  }
  if (libraryKind.value === 'doujin' && lib.resolvedKind !== 'doujin') {
    return '保存后会从文件名补认作者、原作、展会和汉化组，阅读进度不变。'
  }
  return `当前生效：${resolved}`
})
const busy = ref(false)
const error = ref('')
const confirmDeletion = ref(false)
const confirmation = ref('')
const gate = computed(() => writesUnavailable(settings.value?.allowFileWrites))
let storedWrites = props.library?.allowFileWrites
let storedMarker = props.library?.scanRequireMarker
let storedAutoTrash = props.library?.emptyTrashAfterScan
let storedKind: LibraryKind = props.library?.rrKind ?? 'auto'

async function save() {
  const {
    id, unavailable, allowFileWrites, lastScanAt: _scanAt, lastScanStatus: _scanStatus,
    rrKind: _rrKind, resolvedKind: _resolvedKind, kindEvidence: _kindEvidence, ...fields
  } = draft.value
  if (!fields.name.trim() || !fields.root.trim()) {
    tab.value = 'basic'
    error.value = t('adminLibraryRequired')
    return
  }
  // Validate destructive changes before any settings or file-write requests.
  if (fields.emptyTrashAfterScan && (!storedAutoTrash || !fields.scanRequireMarker)) {
    const warning = fields.scanRequireMarker ? 'adminAutoTrashConfirm' : 'adminAutoTrashUnprotected'
    if (!window.confirm(t(warning, { name: fields.name.trim() }))) {
      tab.value = 'scan'
      return
    }
  }
  busy.value = true
  error.value = ''
  try {
    if (id && storedWrites && !allowFileWrites) {
      await setLibraryWrites(id, false)
      storedWrites = false
    }
    if (id) {
      // Omit untouched settings. A lost PATCH response leaves submitted values
      // unknown, so even reverting to the original value must send it on retry.
      if (fields.scanRequireMarker === storedMarker) delete fields.scanRequireMarker
      else storedMarker = undefined
      if (fields.emptyTrashAfterScan === storedAutoTrash) delete fields.emptyTrashAfterScan
      else storedAutoTrash = undefined
    }
    const saved = await saveLibrary({
      ...fields,
      name: fields.name.trim(),
      root: fields.root.trim(),
      oneshotsDirectory: fields.oneshotsDirectory?.trim() || null,
      scanDirectoryExclusions: scanExclusions.value.split(/\r?\n/).filter(line => line.trim()),
    }, id || undefined)
    storedMarker = fields.scanRequireMarker ?? storedMarker
    storedAutoTrash = fields.emptyTrashAfterScan ?? storedAutoTrash
    const targetId = id || (saved && typeof saved === 'object' && 'id' in saved ? saved.id : '')
    if (targetId && libraryKind.value !== storedKind) {
      await setLibraryKind(targetId, libraryKind.value)
      storedKind = libraryKind.value
    }
    if (id && allowFileWrites && !storedWrites && !gate.value) {
      await setLibraryWrites(id, true)
      storedWrites = true
    }
    if (id) await submitLibraryJob(id, 'scan')
    emit('saved', fields.name.trim())
  } catch (cause) {
    error.value = describeApiError(cause)
    if (id) void refreshLibraries()
  } finally { busy.value = false }
}

async function remove() {
  if (!props.library || confirmation.value !== props.library.name) return
  busy.value = true
  error.value = ''
  try { await deleteLibrary(props.library.id); emit('saved', null) }
  catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}
</script>

<template>
  <Drawer :title="library?.name ?? t('adminNewLibrary')" :busy="busy" @close="emit('close')">
    <nav class="admin-tabs" :aria-label="t('adminLibraryEditor')">
      <button v-for="(label, value) in tabs" :key="value" type="button" :aria-pressed="tab === value"
        :disabled="busy" @click="tab = value">{{ t(label) }}</button>
    </nav>
    <form class="admin-drawer-form" novalidate @submit.prevent="save">
      <div class="admin-drawer-body">
        <fieldset :disabled="busy">
          <div v-show="tab === 'basic'" class="admin-fields">
            <label class="admin-field">{{ t('adminName') }}<input v-model="draft.name" autofocus></label>
            <FolderPicker v-model="draft.root" id="admin-library-folder" :label="t('adminDirectory')" :disabled="busy" compact />
            <label class="admin-field">{{ t('adminCover') }}<select v-model="draft.seriesCover">
              <option v-for="(label, value) in covers" :value="value" :key="value">{{ t(label) }}</option>
            </select></label>
            <label class="admin-field">书库类型
              <select v-model="libraryKind" aria-label="书库类型">
                <option value="auto">自动判断</option>
                <option value="normal">普通漫画</option>
                <option value="doujin">同人志 / 本子</option>
              </select>
            </label>
            <p class="admin-meta">{{ kindSummary }}</p>
          </div>
          <div v-show="tab === 'scan'" class="admin-fields">
            <label v-for="(label, field) in scanOptions" :key="field" class="admin-check">
              <input v-model="draft[field]" type="checkbox"><span>{{ t(label) }}</span>
            </label>
            <label class="admin-check">
              <input v-model="draft.scanRequireMarker" type="checkbox" aria-describedby="scan-marker-help"><span>{{ t('adminScanRequireMarker') }}</span>
            </label>
            <p id="scan-marker-help" class="admin-meta">{{ t('adminScanMarkerHelp') }}</p>
            <label class="admin-check">
              <input v-model="draft.emptyTrashAfterScan" type="checkbox" aria-describedby="auto-trash-help"><span>{{ t('adminAutoTrash') }}</span>
            </label>
            <p id="auto-trash-help" class="admin-meta">{{ t('adminAutoTrashHelp') }}</p>
            <p v-if="draft.emptyTrashAfterScan && !draft.scanRequireMarker" class="admin-meta bad">
              {{ t('adminAutoTrashRisk') }}
            </p>
            <label class="admin-field">{{ t('adminScanInterval') }}<select v-model="draft.scanInterval">
              <option v-for="(label, value) in intervals" :value="value" :key="value">{{ t(label) }}</option>
            </select></label>
            <label class="admin-field">{{ t('adminOneshots') }}<input v-model="draft.oneshotsDirectory" placeholder="_oneshots"></label>
            <label class="admin-field">{{ t('adminScanExclusions') }}<textarea v-model="scanExclusions" class="scan-exclusions" rows="3" /></label>
          </div>
          <div v-show="tab === 'metadata'" class="admin-fields">
            <label v-for="(label, field) in metadataOptions" :key="field" class="admin-check">
              <input v-model="draft[field]" type="checkbox"><span>{{ t(label) }}</span>
            </label>
          </div>
          <div v-show="tab === 'files'" class="admin-fields">
            <div class="admin-danger-zone">
              <h3>{{ t('adminFileGate') }}</h3>
              <p>{{ gate || t('adminGlobalOn') }}</p>
              <p v-if="!library">{{ t('adminSaveLibraryFirst') }}</p>
              <label class="admin-check"><input v-model="draft.allowFileWrites" type="checkbox"
                :disabled="!library || (!!gate && !draft.allowFileWrites)">{{ t('adminLibraryWriteToggle') }}</label>
            </div>
            <label class="admin-check"><input v-model="draft.repairExtensions" type="checkbox"
              :disabled="!!gate || !draft.allowFileWrites">{{ t('adminRepairExtensions') }}</label>
            <label class="admin-check"><input v-model="draft.convertToCbz" type="checkbox"
              :disabled="!!gate || !draft.allowFileWrites">{{ t('adminConvertCbz') }}</label>
            <p class="admin-meta">{{ t('adminAutomaticPerHash') }}</p>
            <div v-if="library" class="admin-danger-zone">
              <h3>{{ t('adminDangerZone') }}</h3><p>{{ t('adminDeleteLibraryHelp') }}</p>
              <button v-if="!confirmDeletion" type="button" class="admin-btn danger" @click="confirmDeletion = true">{{ t('adminDeleteLibrary') }}…</button>
              <template v-else>
                <label class="admin-field">{{ t('adminTypeLibraryName', { name: library.name }) }}<input v-model="confirmation"></label>
                <div class="admin-actions"><button type="button" class="admin-btn danger" :disabled="confirmation !== library.name" @click="remove">{{ t('adminDeleteLibrary') }}</button>
                  <button type="button" class="admin-btn" @click="confirmDeletion = false; confirmation = ''">{{ t('adminCancel') }}</button></div>
              </template>
            </div>
          </div>
        </fieldset>
      </div>
      <p v-if="error" class="admin-error admin-drawer-error" role="alert">{{ error }}</p>
      <footer class="admin-drawer-foot">
        <button type="button" class="admin-btn" :disabled="busy" @click="emit('close')">{{ t('adminCancel') }}</button>
        <button class="admin-btn primary" :disabled="busy">{{ t('adminSaveAndScan') }}</button>
      </footer>
    </form>
  </Drawer>
</template>

<style scoped>
.scan-exclusions {
  min-width: 0; resize: vertical; padding: 5px 8px; background: var(--raised);
  border: 1px solid var(--line); color: var(--text); font: inherit;
}
</style>
