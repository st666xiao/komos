<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, provide, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { getPluginCatalog, type PluginCatalog } from '../api/plugins'
import { ApiError, describeApiError } from '../api/client'
import { listManagedLibraries, readSettings, type ManagedLibrary, type ServerSettings } from '../api/admin'
import { readCheckup, type Checkup } from '../api/adminCheckup'
import { subscribeEvents, type ServerEvents } from '../api/sse'
import { adminContext } from '../components/admin/context'
import { t } from '../i18n'
import Duty from '../components/admin/Duty.vue'
import Libraries from '../components/admin/Libraries.vue'
import Users from '../components/admin/Users.vue'
import Duplicates from '../components/admin/Duplicates.vue'
import ImportBooks from '../components/admin/ImportBooks.vue'
import Plugins from '../components/admin/Plugins.vue'
import Tasks from '../components/admin/Tasks.vue'
import AdminAppearance from '../components/admin/AdminAppearance.vue'
import Settings from '../components/admin/Settings.vue'
import VersionInfo from '../components/admin/VersionInfo.vue'
import MediaProblems from '../components/admin/MediaProblems.vue'
import DuplicateFiles from '../components/admin/DuplicateFiles.vue'
import MissingPosters from '../components/admin/MissingPosters.vue'
import CatalogHistory from '../components/admin/CatalogHistory.vue'
import CheckStats from '../components/admin/CheckStats.vue'
import { pendingRestartSettings } from '../lib/g5-settings'
import '../styles/admin.css'

const groups = [
  { title: null, links: [{ path: '', label: 'adminDuty', component: Duty }] },
  { title: 'adminContent', links: [
    { path: 'libraries', label: 'libraries', component: Libraries },
    { path: 'duplicates', label: 'adminDuplicates', component: Duplicates },
    { path: 'import', label: 'adminImport', component: ImportBooks },
  ] },
  { title: 'adminTroubleshoot', links: [
    { path: 'media-problems', label: 'adminMediaProblems', component: MediaProblems },
    { path: 'duplicate-files', label: 'adminDuplicateFiles', component: DuplicateFiles },
    { path: 'missing-posters', label: 'adminMissingPosters', component: MissingPosters },
    { path: 'history', label: 'adminCatalogHistory', component: CatalogHistory },
    { path: 'stats', label: 'adminStats', component: CheckStats },
  ] },
  { title: 'adminPeople', links: [{ path: 'users', label: 'adminUsers', component: Users }] },
  { title: 'adminSystem', links: [
    { path: 'tasks', label: 'adminTasks', component: Tasks },
    { path: 'plugins', label: 'plugins', component: Plugins },
    { path: 'appearance', label: 'adminAppearance', component: AdminAppearance },
    { path: 'settings', label: 'adminSettings', component: Settings },
    { path: 'updates', label: 'adminUpdates', component: VersionInfo },
  ] },
] as const

const route = useRoute()
const router = useRouter()
const pluginCatalog = shallowRef<PluginCatalog>()
const pluginsAvailable = ref(false)
const sideNav = ref<HTMLElement>()
const visibleGroups = computed(() => groups.map(group => ({
  title: group.title,
  links: ([...group.links] as (typeof groups[number]['links'][number])[])
    .filter(link => link.path !== 'plugins' || pluginsAvailable.value),
})))
const active = computed(() => visibleGroups.value.flatMap(group => group.links)
  .find(link => link.path === (route.params.section || '')) ?? groups[0].links[0])

function scrollActiveAdminLink() {
  const side = sideNav.value
  const current = side?.querySelector<HTMLElement>('[aria-current="page"]')
  if (side && current && side.scrollWidth > side.clientWidth) {
    current.scrollIntoView({ inline: 'center', block: 'nearest' })
  }
}

onMounted(scrollActiveAdminLink)
watch(active, () => {
  void nextTick(scrollActiveAdminLink)
})
const pendingRestart = computed(() => pendingRestartSettings(settings.value))

const libraries = shallowRef<ManagedLibrary[]>()
const settings = shallowRef<ServerSettings>()
const queue = shallowRef<ServerEvents['TaskQueueStatus']>()
const checkup = shallowRef<Checkup>()
const checkupError = ref('')
const counts = computed<Record<string, number | undefined>>(() => ({
  'media-problems': checkup.value?.mediaProblems.total,
  'duplicate-files': checkup.value?.duplicateFiles.confirmedGroups,
  'missing-posters': checkup.value?.missingPosters.total,
}))
const connection = ref(false)
const revision = ref(0)
const libraryError = ref('')
const settingsError = ref('')
const lifetime = new AbortController()
void getPluginCatalog(lifetime.signal).then(catalog => {
  if (lifetime.signal.aborted) return
  pluginCatalog.value = catalog
  pluginsAvailable.value = true
}).catch(error => {
  if (lifetime.signal.aborted) return
  if (error instanceof ApiError && error.status === 404) {
    if (route.params.section === 'plugins') void router.replace('/admin')
  } else {
    pluginsAvailable.value = true
  }
})
let libraryRequest: AbortController | undefined
let checkupRequest: AbortController | undefined
let timer: ReturnType<typeof setTimeout> | undefined

async function refreshLibraries() {
  libraryRequest?.abort()
  const request = new AbortController()
  libraryRequest = request
  libraryError.value = ''
  try {
    const details = await listManagedLibraries(request.signal)
    if (!request.signal.aborted) libraries.value = details
  } catch (cause) {
    if (!request.signal.aborted) libraryError.value = describeApiError(cause)
  }
}

async function refreshSettings() {
  settingsError.value = ''
  try { settings.value = await readSettings(lifetime.signal) }
  catch (cause) { if (!lifetime.signal.aborted) settingsError.value = describeApiError(cause) }
}

async function refreshCheckup() {
  checkupRequest?.abort()
  const request = new AbortController()
  checkupRequest = request
  checkupError.value = ''
  try {
    const result = await readCheckup(request.signal)
    if (!request.signal.aborted) checkup.value = result
  } catch (cause) {
    if (!request.signal.aborted) checkupError.value = describeApiError(cause)
  }
}

function catalogChanged() {
  clearTimeout(timer)
  timer = setTimeout(() => {
    revision.value++
    void refreshLibraries()
  }, 300)
}

const stop = subscribeEvents({
  TaskQueueStatus(event) {
    if (queue.value?.count !== event.count && event.count === 0) catalogChanged()
    queue.value = event
  },
  LibraryScanProgress(event) {
    libraries.value = libraries.value?.map(row => row.id === event.libraryId ? { ...row, scan: event.progress } : row)
    if (!event.progress) catalogChanged()
  },
  LibraryAdded: catalogChanged, LibraryChanged: catalogChanged, LibraryDeleted: catalogChanged,
  BookAdded: catalogChanged, BookChanged: catalogChanged, BookDeleted: catalogChanged,
}, state => {
  connection.value = state === 'open'
  if (!connection.value) queue.value = undefined
})

watch(revision, refreshCheckup, { immediate: true })
const checkupTimer = setInterval(refreshCheckup, 15_000)
provide(adminContext, { libraries, settings, settingsError, checkup, queue, connection, revision, refreshLibraries, refreshSettings })
onUnmounted(() => {
  stop()
  clearInterval(checkupTimer)
  checkupRequest?.abort()
  clearTimeout(timer)
  libraryRequest?.abort()
  lifetime.abort()
})
void refreshLibraries()
void refreshSettings()
</script>

<template>
  <div class="admin-room">
    <nav ref="sideNav" class="admin-side" :aria-label="t('adminNavigation')">
      <div v-for="(group, index) in visibleGroups" :key="index" class="admin-nav-group">
        <span v-if="group.title" class="admin-meta">{{ t(group.title) }}</span>
        <RouterLink v-for="entry in group.links" :key="entry.path" :to="entry.path ? '/admin/' + entry.path : '/admin'"
          :aria-current="active.path === entry.path ? 'page' : undefined">{{ t(entry.label) }}<small v-if="counts[entry.path] !== undefined"
            class="admin-nav-count">{{ counts[entry.path] }}{{ entry.path === 'duplicate-files' ? ' 组' : '' }}</small></RouterLink>
      </div>
    </nav>
    <div class="admin-pane">
      <p v-if="pendingRestart.length" class="admin-restart-banner" data-testid="admin-restart-banner" aria-live="polite">
        {{ t('adminRestartBanner', { items: pendingRestart.join('、') }) }}
      </p>
      <p v-if="libraryError" class="admin-error" role="alert">{{ libraryError }} <button class="admin-link" @click="refreshLibraries">{{ t('readerRetry') }}</button></p>
      <p v-if="settingsError" class="admin-error" role="alert">{{ settingsError }} <button class="admin-link" @click="refreshSettings">{{ t('readerRetry') }}</button></p>
      <p v-if="checkupError && active.path === ''" class="admin-error" role="alert">{{ checkupError }}
        <button class="admin-link" @click="refreshCheckup">{{ t('readerRetry') }}</button></p>
      <Plugins v-if="active.path === 'plugins'" :initial-catalog="pluginCatalog" @catalog="pluginCatalog = $event" />
      <component v-else :is="active.component" :key="active.path" />
    </div>
  </div>
</template>
