<script setup lang="ts">
import { inject, ref, watch } from 'vue'
import { hashGroups, type HashGroup, type HashTab } from '../../api/admin'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { adminContext } from './context'
import DuplicateGroup from './DuplicateGroup.vue'

const { revision } = inject(adminContext)!
const tabs = { unknown: 'adminUnclassified', DELETE_AUTO: 'adminAds', DELETE_MANUAL: 'adminManual', IGNORE: 'adminIgnored' } as const
const tab = ref<HashTab>('unknown')
const page = ref(0)
const refresh = ref(0)
const groups = ref<HashGroup[]>()
const totalPages = ref(0)
const error = ref('')
const message = ref('')
const loading = ref(false)

watch([tab, page, refresh, revision], async (_, __, cleanup) => {
  const request = new AbortController()
  cleanup(() => request.abort())
  error.value = ''
  loading.value = true
  try {
    const data = await hashGroups(tab.value, page.value, 6, request.signal)
    if (request.signal.aborted) return
    if (!data.content.length && page.value > 0) {
      page.value = Math.max(0, data.totalPages - 1)
      return
    }
    groups.value = data.content
    totalPages.value = data.totalPages
  } catch (cause) { if (!request.signal.aborted) error.value = describeApiError(cause) }
  finally { if (!request.signal.aborted) loading.value = false }
}, { immediate: true })

function change(next: HashTab) {
  if (next === tab.value) return
  groups.value = undefined
  message.value = ''
  page.value = 0
  tab.value = next
}
</script>

<template>
  <header class="admin-heading"><div><h1>{{ t('adminDuplicates') }}</h1><p>{{ t('adminDuplicatesHelp') }}</p></div></header>
  <div class="admin-block">
    <div class="admin-actions">
      <button v-for="(label, key) in tabs" :key="key" class="admin-chip" :aria-pressed="key === tab" @click="change(key)">{{ t(label) }}</button>
    </div>
    <p v-if="message" class="admin-message" role="status">{{ message }}</p>
    <p v-if="error" class="admin-error" role="alert">{{ error }} <button class="admin-link" @click="refresh++">{{ t('readerRetry') }}</button></p>
    <p v-else-if="!groups?.length" class="admin-meta">{{ t(loading ? 'opening' : 'adminNoDuplicates') }}</p>
    <DuplicateGroup v-for="group in groups" :key="tab + group.hash" :group="group" :tab="tab"
      @changed="message = $event; refresh++" />
    <div v-if="totalPages > 1" class="admin-actions">
      <button class="admin-btn small" :disabled="loading || page === 0" @click="page--">{{ t('adminPrev') }}</button>
      <button class="admin-btn small" :disabled="loading || page + 1 >= totalPages" @click="page++">{{ t('adminNext') }}</button>
    </div>
  </div>
</template>
