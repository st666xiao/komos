<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, shallowRef } from 'vue'
import {
  addPluginRepo, changePlugin, checkLocalPlugin, getPluginCatalog, installLocalPlugin, installRepoPlugin,
  listPluginRepos, loadSources, refreshPluginRepo, removePluginRepo, sources, testPlugin, uninstallPlugin, upgradePlugin,
  type AvailablePlugin, type InstalledPlugin, type LocalFiles, type PluginAccess, type PluginCatalog,
  type PluginManifest, type PluginRepo,
} from '../../api/plugins'
import { t } from '../../i18n'
import { pluginErrorText, pluginRequestError } from '../../lib/source-ui'
import SourceLogin from '../source/SourceLogin.vue'
import Drawer from './Drawer.vue'
import PluginPermissions from './PluginPermissions.vue'

const props = defineProps<{ initialCatalog?: PluginCatalog }>()
const emit = defineEmits<{ catalog: [PluginCatalog] }>()
type Review = {
  manifest: PluginManifest
  previous?: PluginManifest
  previousVersion?: string
  widened: string[]
  origin: string
}
type Dialog = { kind: 'local' } | { kind: 'repo'; review: Review; entry: AvailablePlugin }
  | { kind: 'upgrade' | 'permissions'; review: Review; plugin: InstalledPlugin }
  | { kind: 'remove' | 'login'; plugin: InstalledPlugin }

const catalog = shallowRef(props.initialCatalog)
const repositories = shallowRef<PluginRepo[]>([])
const busy = ref(false)
const loading = ref(true)
const error = ref('')
const dialogError = ref('')
const notice = ref('')
const repoUrl = ref('')
const dialog = shallowRef<Dialog>()
const access = ref<PluginAccess>('admin')
const wasm = shallowRef<File>()
const manifest = shallowRef<File>()
const localReview = shallowRef<Review>()
const lifetime = new AbortController()
const choices = ['admin', 'all'] as const

const review = computed(() => {
  if (dialog.value?.kind === 'local') return localReview.value
  if (dialog.value && 'review' in dialog.value) return dialog.value.review
})
const isUpgrade = computed(() => dialog.value?.kind === 'upgrade' || !!localReview.value?.previousVersion)
const sourceLoggedIn = computed(() => {
  const target = dialog.value
  return target?.kind === 'login' && sources.value.some(entry => entry.id === target.plugin.id && entry.loggedIn)
})
const dialogTitle = computed(() => {
  if (dialog.value?.kind === 'remove') return t('pluginUninstallTitle', { name: dialog.value.plugin.name })
  if (dialog.value?.kind === 'permissions' && review.value) return t('pluginPermissionTitle', { name: review.value.manifest.name })
  if (review.value) return t(isUpgrade.value ? 'pluginUpgradeTitle' : 'pluginInstallTitle', { name: review.value.manifest.name })
  return t('pluginFileInstall')
})

function accessLabel(value: PluginAccess) { return t(value === 'admin' ? 'pluginAdminOnly' : 'pluginEveryone') }
function repoLabel(id?: string | null) {
  const repo = repositories.value.find(repo => repo.id === id)
  return repo ? repo.error ? repo.name : t('pluginVerifiedRepo', { name: repo.name }) : ''
}
function renderedDate(date: string) { return new Date(date).toLocaleString('zh-CN') }

async function reload(catalogToo = true) {
  await Promise.all([
    catalogToo ? getPluginCatalog(lifetime.signal).then(value => {
      catalog.value = value
      emit('catalog', value)
    }) : undefined,
    listPluginRepos(lifetime.signal).then(value => { repositories.value = value }),
  ])
}

onMounted(async () => {
  try { await reload(!catalog.value) }
  catch (cause) { if (!lifetime.signal.aborted) error.value = pluginRequestError(cause) }
  finally { loading.value = false }
})
onUnmounted(() => lifetime.abort())

function open(value: Dialog, initialAccess: PluginAccess = 'admin') {
  access.value = initialAccess
  wasm.value = undefined
  manifest.value = undefined
  localReview.value = undefined
  dialogError.value = ''
  dialog.value = value
}
function dismiss() { dialog.value = undefined; wasm.value = undefined; manifest.value = undefined; localReview.value = undefined }

async function run(action: () => Promise<void>, inDialog = false) {
  if (busy.value) return
  busy.value = true
  const target = inDialog ? dialogError : error
  target.value = ''
  notice.value = ''
  try { await action() }
  catch (cause) { if (!lifetime.signal.aborted) target.value = pluginRequestError(cause) }
  finally { busy.value = false }
}

async function readFile(event: Event, type: 'wasm' | 'manifest') {
  const file = (event.target as HTMLInputElement).files?.[0]
  if (type === 'wasm') wasm.value = file
  else manifest.value = file
  localReview.value = undefined
  dialogError.value = ''
  if (!wasm.value || !manifest.value) return
  const files = { wasm: wasm.value, manifest: manifest.value }
  await run(async () => {
    const result = await checkLocalPlugin(files)
    const previous = catalog.value?.installed.find(plugin => plugin.id === result.manifest.id)
    if (previous) access.value = previous.access
    localReview.value = {
      manifest: result.manifest, previous: previous?.manifest, previousVersion: result.previousVersion ?? undefined,
      widened: result.widened, origin: t('pluginLocalFiles'),
    }
  }, true)
}

function permissions(plugin: InstalledPlugin) {
  if (!plugin.manifest) return
  open({ kind: 'permissions', plugin, review: {
    manifest: plugin.manifest, widened: [], origin: repoLabel(plugin.repoId),
  } })
}
function reviewInstall(entry: AvailablePlugin) {
  open({ kind: 'repo', entry, review: { manifest: entry.manifest, widened: [], origin: repoLabel(entry.repoId) } })
}
function reviewUpgrade(plugin: InstalledPlugin) {
  const update = plugin.update
  if (!update) return
  if (!update.widened.length) {
    void run(async () => {
      await upgradePlugin(plugin.id, update.version, false)
      await reload()
      await loadSources(true)
    })
    return
  }
  open({ kind: 'upgrade', plugin, review: {
    manifest: update.manifest, previous: plugin.manifest, previousVersion: plugin.version,
    widened: update.widened, origin: repoLabel(plugin.repoId),
  } }, plugin.access)
}

function confirm() {
  const target = dialog.value
  if (!target) return
  const files: LocalFiles | undefined = manifest.value && wasm.value ? { manifest: manifest.value, wasm: wasm.value } : undefined
  void run(async () => {
    if (target.kind === 'remove') await uninstallPlugin(target.plugin.id)
    else if (target.kind === 'upgrade') await upgradePlugin(target.plugin.id, target.review.manifest.version, true)
    else if (target.kind === 'repo') await installRepoPlugin(target.entry, access.value)
    else if (target.kind === 'local' && files && localReview.value) await installLocalPlugin(files, access.value)
    else return
    dismiss()
    try { await Promise.all([reload(), loadSources(true)]) }
    catch (cause) { if (!lifetime.signal.aborted) error.value = pluginRequestError(cause) }
  }, true)
}

function change(plugin: InstalledPlugin, changes: { enabled?: boolean; access?: PluginAccess }) {
  void run(async () => {
    await changePlugin(plugin.id, changes)
    await Promise.all([reload(), loadSources(true)])
  })
}

function refreshAll() {
  void run(async () => {
    let failed = false
    for (const repository of repositories.value) {
      if (lifetime.signal.aborted) return
      try { await refreshPluginRepo(repository.id) }
      catch { failed = true }
    }
    await reload()
    if (failed) error.value = t('pluginRefreshFailed')
  })
}
function addRepo() {
  void run(async () => {
    await addPluginRepo(repoUrl.value.trim())
    repoUrl.value = ''
    await reload()
  })
}
function removeRepo(id: string) {
  void run(async () => { await removePluginRepo(id); await reload() })
}
function probe(id: string) {
  void run(async () => {
    try {
      const result = await testPlugin(id)
      notice.value = t('pluginTestResult', { count: result.count, ms: result.elapsedMs })
    } finally {
      await reload()
    }
  })
}
function onLoginChanged() {
  dismiss()
  void loadSources(true).catch(cause => { error.value = pluginRequestError(cause) })
}
</script>

<template>
  <div class="plugin-admin">
    <header class="admin-heading">
      <div><h1>{{ t('plugins') }}</h1><p>{{ t('pluginIntro') }}</p></div>
      <button class="admin-btn" type="button" :disabled="busy || loading || !catalog" @click="open({ kind: 'local' })">{{ t('pluginFileInstall') }}</button>
    </header>
    <p v-if="loading" role="status" class="admin-meta">{{ t('sourceLoading') }}</p>
    <p v-if="error" class="admin-error" role="alert">{{ error }}
      <button v-if="!catalog" class="admin-link" type="button" :disabled="busy" @click="run(() => reload())">{{ t('sourceRetry') }}</button>
    </p>
    <p v-if="notice" class="admin-message" role="status">{{ notice }}</p>
    <template v-if="catalog">
      <section class="admin-block">
        <header class="admin-block-head">
          <h2>{{ t('pluginInstalled') }}</h2>
          <span class="admin-meta">{{ t('pluginInstalledCount', { count: catalog.installed.length, size: (catalog.bytes / 1024 / 1024).toFixed(2) + ' MiB' }) }}</span>
        </header>
        <p v-if="!catalog.installed.length" class="admin-meta">{{ t('pluginEmpty') }}</p>
        <article v-for="plugin in catalog.installed" :key="plugin.id" class="plugin-row" :class="{ off: !plugin.enabled }">
          <span class="plugin-icon" aria-hidden="true">{{ plugin.name.slice(0, 1) }}</span>
          <div class="plugin-name">
            <b>{{ plugin.name }}</b>
            <span class="admin-meta">{{ plugin.builtin ? t('pluginBuiltin') : plugin.version }}</span>
            <span v-if="!plugin.builtin" class="admin-badge" :class="{ ok: plugin.enabled && !plugin.failures }">
              {{ plugin.enabled ? (plugin.failures ? pluginErrorText(plugin.lastError) : t('pluginHealthy')) : t('pluginDisabled') }}
            </span>
            <span v-if="plugin.adult" class="admin-badge">{{ t('pluginAdult') }}</span>
            <span v-if="plugin.update" class="admin-badge warn">{{ t('pluginNewVersion', { version: plugin.update.version }) }}</span>
          </div>
          <div class="plugin-control">
            <span class="admin-meta" aria-hidden="true">{{ t('pluginEnabled') }}</span>
            <button class="plugin-switch" type="button" :aria-label="t('pluginEnabled')" :aria-pressed="plugin.enabled"
              :disabled="busy" @click="change(plugin, { enabled: !plugin.enabled })" />
          </div>
          <p class="plugin-details admin-meta">
            {{ plugin.builtin ? t('pluginScraper') : (plugin.manifest?.permissions?.domains.join(' · ') || plugin.manifest?.description) }}
            <time v-if="plugin.lastUsedAt" :datetime="plugin.lastUsedAt"> · {{ renderedDate(plugin.lastUsedAt) }}</time>
          </p>
          <div v-if="!plugin.builtin" class="plugin-details plugin-actions">
            <div class="plugin-segment" role="group" :aria-label="t('pluginAccess')">
              <button v-for="value in choices" :key="value" type="button" :aria-pressed="plugin.access === value"
                :disabled="busy" @click="change(plugin, { access: value })">{{ accessLabel(value) }}</button>
            </div>
            <button class="admin-link" type="button" :disabled="busy" @click="permissions(plugin)">{{ t('pluginPermissions') }}</button>
            <button v-if="plugin.enabled && plugin.kind === 'source'" class="admin-link" type="button" :disabled="busy" @click="probe(plugin.id)">{{ t('pluginTest') }}</button>
            <button v-if="plugin.enabled && plugin.manifest?.login?.fields.length" class="admin-link" type="button"
              :disabled="busy" @click="open({ kind: 'login', plugin })">{{ t('pluginLogin') }}</button>
            <button class="admin-link" type="button" :disabled="busy" @click="open({ kind: 'remove', plugin })">{{ t('pluginUninstall') }}</button>
          </div>
          <div v-if="plugin.update" class="plugin-details plugin-banner">
            <span>{{ plugin.update.widened.length ? t('pluginChanges', { count: plugin.update.widened.length }) : t('pluginNewVersion', { version: plugin.update.version }) }}
              <small v-if="plugin.update.widened.some(key => key.startsWith('domain '))" class="admin-meta">
                {{ plugin.update.widened.filter(key => key.startsWith('domain ')).map(key => key.slice(7)).join(' · ') }}
              </small>
            </span>
            <button class="admin-btn small" type="button" :disabled="busy" @click="reviewUpgrade(plugin)">{{ t(plugin.update.widened.length ? 'pluginInspectUpgrade' : 'pluginUpgrade') }}</button>
          </div>
          <div v-if="plugin.failures && plugin.lastError" class="plugin-details plugin-banner failed">
            <span>{{ t('pluginFailures', { count: plugin.failures, error: pluginErrorText(plugin.lastError) }) }}</span>
            <time v-if="plugin.lastErrorAt" class="admin-meta" :datetime="plugin.lastErrorAt">{{ renderedDate(plugin.lastErrorAt) }}</time>
          </div>
        </article>
      </section>
      <section class="admin-block">
        <header class="admin-block-head">
          <h2>{{ t('pluginRepos') }}</h2>
          <button type="button" class="admin-link" :disabled="busy || !repositories.length" @click="refreshAll">{{ t('pluginRefresh') }}</button>
        </header>
        <p v-if="!repositories.length" class="admin-meta">{{ t('pluginNoRepos') }}</p>
        <article v-for="repo in repositories" :key="repo.id" class="plugin-row">
          <span class="plugin-icon" aria-hidden="true">{{ t('pluginRepos').slice(0, 1) }}</span>
          <div class="plugin-name">
            <b>{{ repo.name }}</b>
            <span class="admin-badge" :class="repo.error ? 'bad' : 'ok'">{{ repo.error ? pluginErrorText(repo.error) : t('pluginSignatureOk') }}</span>
          </div>
          <div class="plugin-control"><button type="button" class="admin-link" :disabled="busy" @click="removeRepo(repo.id)">{{ t('pluginRemoveRepo') }}</button></div>
          <p class="plugin-details admin-meta">{{ repo.url }} · {{ t('pluginRepoEntries', { count: repo.pluginCount }) }}
            <time v-if="repo.checkedAt" :datetime="repo.checkedAt"> · {{ renderedDate(repo.checkedAt) }}</time>
          </p>
          <p class="plugin-details admin-meta">{{ t('pluginPublicKey', { prefix: repo.publicKey.slice(0, 12).match(/.{1,4}/g)?.join(' ') || '' }) }}</p>
          <p v-if="repo.error === 'key-changed'" class="plugin-details admin-error">{{ t('pluginKeyChangedHint') }}</p>
        </article>
        <form class="admin-inline-field plugin-add" @submit.prevent="addRepo">
          <input v-model="repoUrl" type="url" :placeholder="t('pluginRepoUrl')" :aria-label="t('pluginRepoUrl')" required :disabled="busy">
          <button class="admin-btn" type="submit" :disabled="busy">{{ t('pluginAddRepo') }}</button>
        </form>
      </section>
      <section class="admin-block">
        <header class="admin-block-head"><h2>{{ t('pluginAvailable') }}</h2></header>
        <p v-if="!catalog.available.length" class="admin-meta">{{ t('pluginNoAvailable') }}</p>
        <article v-for="entry in catalog.available" :key="entry.repoId + '/' + entry.id" class="plugin-row">
          <span class="plugin-icon" aria-hidden="true">{{ entry.name.slice(0, 1) }}</span>
          <div class="plugin-name"><b>{{ entry.name }}</b><span class="admin-meta">{{ [entry.version, ...entry.languages].join(' · ') }}</span>
            <span v-if="entry.adult" class="admin-badge">{{ t('pluginAdult') }}</span></div>
          <div class="plugin-control"><button class="admin-btn small" type="button" :disabled="busy" @click="reviewInstall(entry)">{{ t('pluginInstall') }}</button></div>
          <p class="plugin-details admin-meta">{{ entry.description }}</p>
        </article>
      </section>
    </template>
    <SourceLogin v-if="dialog?.kind === 'login' && dialog.plugin.manifest?.login"
      :id="dialog.plugin.id" :name="dialog.plugin.name" :fields="dialog.plugin.manifest.login.fields"
      :secrets-configured="catalog?.secretsConfigured" :logged-in="sourceLoggedIn"
      @close="dismiss" @changed="onLoginChanged" />
    <Drawer v-else-if="dialog" :title="dialogTitle" :busy="busy" @close="dismiss">
      <div class="admin-drawer-body admin-fields">
        <template v-if="dialog.kind === 'local'">
          <label class="admin-field">{{ t('pluginWasmFile') }}<input type="file" accept=".wasm" :disabled="busy" @change="readFile($event, 'wasm')"></label>
          <label class="admin-field">{{ t('pluginManifestFile') }}<input type="file" accept=".json" :disabled="busy" @change="readFile($event, 'manifest')"></label>
          <p v-if="busy && !review" role="status">{{ t('pluginChecking') }}</p>
        </template>
        <p v-if="dialog.kind === 'remove'">{{ t('pluginUninstallWarning') }}</p>
        <template v-if="review">
          <PluginPermissions :manifest="review.manifest" :previous="review.previous" :widened="review.widened"
            :unsigned="dialog.kind === 'local'"
            :secrets-configured="!!catalog?.secretsConfigured" :origin="review.origin" />
          <label v-if="dialog.kind !== 'permissions'" class="admin-field">{{ t('pluginAccess') }}
            <select v-model="access" :disabled="busy || isUpgrade">
              <option v-for="value in choices" :key="value" :value="value">{{ accessLabel(value) }}</option>
            </select>
          </label>
        </template>
        <p v-if="dialogError" class="admin-error" role="alert">{{ dialogError }}</p>
      </div>
      <footer class="admin-drawer-foot">
        <button type="button" class="admin-btn" :disabled="busy" @click="dismiss">{{ t(dialog.kind === 'permissions' ? 'adminClose' : 'adminCancel') }}</button>
        <button v-if="dialog.kind !== 'permissions'" type="button" class="admin-btn" :class="dialog.kind === 'remove' ? 'danger' : 'primary'"
          :disabled="busy || (!review && dialog.kind !== 'remove')" @click="confirm">
          {{ t(dialog.kind === 'remove' ? 'pluginUninstall' : isUpgrade ? 'pluginAgreeUpgrade' : 'pluginAgreeInstall') }}
        </button>
      </footer>
    </Drawer>
  </div>
</template>

<style scoped>
.admin-heading, .admin-block-head { flex-wrap: wrap; }
.plugin-row { display: grid; grid-template-columns: 44px minmax(0,1fr) auto; align-items: start; gap: 6px calc(var(--gap) * .75); padding-block: var(--row-y); border-bottom: 1px solid var(--line); overflow-wrap: anywhere; }
.plugin-row.off .plugin-name b { color: var(--dim); }
.plugin-icon { grid-row: span 2; display: grid; place-items: center; aspect-ratio: 1; background: var(--raised); border: var(--ink-w-thin) solid var(--ink); font: 20px var(--serif); }
.plugin-name, .plugin-actions, .plugin-control, .plugin-banner { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }
.plugin-details { grid-column: 2 / -1; }
.plugin-switch { position: relative; height: 24px; width: 44px; border: var(--ink-w-thin) solid var(--ink); border-radius: var(--btn-radius); }
.plugin-switch::after { content: ''; position: absolute; inset: 2px auto 2px 2px; width: 16px; background: var(--dim); }
.plugin-switch[aria-pressed=true] { background: var(--hanko); border-color: var(--hanko); }
.plugin-switch[aria-pressed=true]::after { inset-inline: auto 2px; background: var(--on-hanko); }
.plugin-segment { display: inline-flex; flex-wrap: wrap; border: 1px solid var(--line); }
.plugin-segment button { padding: 4px 8px; font-size: 12px; }
.plugin-segment button[aria-pressed=true] { background: var(--ink); color: var(--paper); }
.plugin-banner { justify-content: space-between; padding: 8px 12px; border-inline-start: var(--ink-w) solid var(--gold); background: var(--raised); }
.plugin-banner.failed { border-color: var(--hanko); color: var(--error-text); }
.plugin-add { margin-top: var(--gap); }
.admin-fields { align-content: start; }
@media (max-width: 620px) {
  .plugin-row { grid-template-columns: 36px minmax(0,1fr); }
  .plugin-control { grid-column: 2; }
}
</style>
