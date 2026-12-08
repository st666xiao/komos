<script setup lang="ts">
import { computed } from 'vue'
import type { PluginManifest } from '../../api/plugins'
import { markNewPermissions } from '../../lib/plugins'
import { t } from '../../i18n'

const props = defineProps<{
  manifest: PluginManifest
  previous?: PluginManifest
  widened: string[]
  unsigned: boolean
  secretsConfigured: boolean
  origin: string
}>()

const rows = computed(() => {
  const { manifest, previous, widened } = props
  const labels = new Map<string, string>()
  if (manifest.permissions) {
    const { domains, insecureHttp, storage, secrets } = manifest.permissions
    for (const domain of domains) labels.set('domain ' + domain, t('pluginDomain', { domain }))
    if (insecureHttp) labels.set('insecureHttp', t('pluginInsecure'))
    if (storage) labels.set('storage', t('pluginStorage'))
    if (secrets) labels.set('secrets', t('pluginSecrets'))
    for (const [key, label, fallback] of [
      ['memoryMb', 'pluginMemory', 32], ['callSecs', 'pluginCall', 20], ['requests', 'pluginRequests', 30],
    ] as const) {
      const value = manifest.limits?.[key] ?? fallback
      labels.set(key, t(label, { value: widened.some(entry => entry.startsWith(key + ' ')) && previous
        ? (previous.limits?.[key] ?? fallback) + ' → ' + value : value }))
    }
  }
  for (const { method, path, access } of manifest.service?.routes ?? []) {
    labels.set('route ' + method + ' ' + path + ' for ' + access,
      t('pluginService', { method, path, access: t(access === 'admin' ? 'pluginAdminOnly' : 'pluginEveryone') }))
  }
  if (manifest.adult) labels.set('adult', t('pluginAdult'))
  if (widened.includes('kind')) labels.set('kind', t('pluginChangedKind'))
  if (widened.includes('origin')) labels.set('origin', t('pluginChangedOrigin'))
  return markNewPermissions([...labels.keys()], widened).map(row => ({ ...row, label: labels.get(row.key) }))
})
</script>

<template>
  <dl class="plugin-permission-meta">
    <dt>{{ t('pluginVersion') }}</dt><dd>{{ previous ? previous.version + ' → ' : '' }}{{ manifest.version }}</dd>
    <dt v-if="origin">{{ t('pluginOrigin') }}</dt><dd v-if="origin">{{ origin }}</dd>
    <dt v-if="manifest.author || manifest.license">{{ t('pluginAuthor') }}</dt>
    <dd v-if="manifest.author || manifest.license">{{ [manifest.author, manifest.license].filter(Boolean).join(' · ') }}</dd>
    <dt v-if="manifest.wasm">{{ t('pluginFile') }}</dt>
    <dd v-if="manifest.wasm">{{ (manifest.wasm.size / 1024 / 1024).toFixed(2) }} MiB · SHA-256 {{ manifest.wasm.sha256.slice(0, 12) }}…</dd>
  </dl>
  <section>
    <h3>{{ t('pluginAllowed') }}</h3>
    <ul class="plugin-permission-list">
      <li v-for="row in rows" :key="row.key" :class="{ added: row.added }">
        <span>{{ row.added ? '＋' : '✓' }}</span><span>{{ row.label }}</span>
      </li>
    </ul>
    <p v-if="manifest.kind === 'source'" class="meta">{{ t('pluginLimited') }}</p>
  </section>
  <div v-if="unsigned || manifest.permissions?.insecureHttp || (manifest.permissions?.secrets && !secretsConfigured)" class="plugin-warning">
    <p v-if="manifest.permissions?.insecureHttp">{{ t('pluginHttpWarning') }}</p>
    <p v-if="unsigned">{{ t('pluginUnsigned') }}</p>
    <p v-if="manifest.permissions?.secrets && !secretsConfigured">{{ t('pluginSecretWarning') }}</p>
  </div>
</template>

<style scoped>
.plugin-permission-meta { display: grid; grid-template-columns: auto minmax(0,1fr); gap: 4px var(--gap); overflow-wrap: anywhere; }
.plugin-permission-meta dt { color: var(--dim); }
.plugin-permission-list { list-style: none; margin-block: 6px; }
.plugin-permission-list li { display: grid; grid-template-columns: 24px minmax(0,1fr); gap: 8px; padding: 8px 0; border-bottom: 1px solid var(--line); overflow-wrap: anywhere; }
.plugin-permission-list li > span:first-child { text-align: center; color: var(--ok); }
.plugin-permission-list li.added { background: color-mix(in srgb, var(--gold) 12%, var(--paper)); }
.plugin-permission-list li.added > span:first-child { color: var(--gold); }
.plugin-warning { padding: 10px 12px; border: 1px solid var(--hanko); color: var(--error-text); }
</style>
