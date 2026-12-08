<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { listKeyUse, type PersonalKey } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import KeyDialog from './KeyDialog.vue'
import { deviceLabel, formatDate, keyIdleDays, keyIsStale, keyPurpose } from './details'

type ListedKey = PersonalKey & { lastUsedAt?: string | null }
const keys = ref<ListedKey[]>([])
const loading = ref(true)
const error = ref('')
const dialog = ref<'create' | PersonalKey>()
const stale = computed(() => keys.value.filter(key => keyIsStale(key)).length)
const controller = new AbortController()
onUnmounted(() => controller.abort())

async function load() {
  loading.value = true
  error.value = ''
  try {
    keys.value = await listKeyUse(controller.signal)
  } catch (cause) {
    if (!controller.signal.aborted) error.value = describeApiError(cause)
  } finally {
    loading.value = false
  }
}
void load()

function purpose(comment: string) {
  const device = keyPurpose(comment)
  return device ? t(deviceLabel[device]) : t('meOtherPurpose')
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meKeys') }}</h2>
    <p class="lede">{{ t('meKeysLead') }}</p>
    <div class="acts key-actions">
      <button type="button" class="btn primary" :disabled="loading" @click="dialog = 'create'">{{ t('meNewKey') }}</button>
    </div>
    <p v-if="stale" class="callout key-note">{{ t('meStaleKeys', { count: stale }) }}</p>
    <p v-if="loading" class="block meta" role="status">{{ t('opening') }}</p>
    <div v-else-if="error" class="block">
      <p class="me-error" role="alert">{{ error }}</p>
      <button type="button" class="btn sm" @click="load">{{ t('readerRetry') }}</button>
    </div>
    <div v-else class="block">
      <p v-if="!keys.length" class="meta">{{ t('meNoKeys') }}</p>
      <table v-else class="tbl">
        <thead><tr><th scope="col">{{ t('meComment') }}</th><th scope="col" class="hide-s">{{ t('meCreated') }}</th>
          <th scope="col">{{ t('meLastUsed') }}</th>
          <th scope="col" class="hide-s">{{ t('mePurpose') }}</th><th scope="col" class="r">{{ t('meAction') }}</th></tr></thead>
        <tbody>
          <tr v-for="key in keys" :key="key.id">
            <td>{{ key.comment }}
              <span class="meta mobile-only">{{ purpose(key.comment) }}</span>
              <span class="meta mobile-only">{{ t('meCreatedOn', { date: formatDate(key.createdDate) }) }}</span></td>
            <td class="hide-s meta">{{ formatDate(key.createdDate) }}</td>
            <td class="meta">{{ key.lastUsedAt ? formatDate(key.lastUsedAt, true) : t('meNeverUsed') }}
              <template v-if="keyIsStale(key)"><br><span class="badge warn">{{ t('meUnusedDays', { days: keyIdleDays(key) }) }}</span></template></td>
            <td class="hide-s"><span class="badge">{{ purpose(key.comment) }}</span></td>
            <td class="r"><button type="button" class="btn sm danger" @click="dialog = key">{{ t('meRevoke') }}</button></td>
          </tr>
        </tbody>
      </table>
    </div>
    <KeyDialog v-if="dialog" :revoke="dialog === 'create' ? undefined : dialog"
      @close="dialog = undefined" @created="key => keys = [key, ...keys]" @revoked="id => keys = keys.filter(key => key.id !== id)" />
  </section>
</template>
