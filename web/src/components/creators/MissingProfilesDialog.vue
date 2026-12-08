<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { RouterLink } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  getMissingProfilesText,
  listMissingProfiles,
  missingProfilesTextUrl,
  type CreatorKind,
  type MissingCreatorItem,
} from '../../api/creators'
import { t } from '../../i18n'
import { authorRoute, circleRoute } from '../../lib/catalog'

const PAGE_SIZE = 20

const props = defineProps<{
  kind: CreatorKind
  library?: string
}>()

const emit = defineEmits<{
  close: []
}>()

const rows = ref<MissingCreatorItem[]>([])
const page = ref(0)
const totalPages = ref(0)
const totalElements = ref(0)
const loading = ref(true)
const copying = ref(false)
const status = ref('')
const error = ref('')
const lifecycle = new AbortController()
let fetchController: AbortController | undefined

onUnmounted(() => {
  lifecycle.abort()
  fetchController?.abort()
})

const downloadHref = computed(() => missingProfilesTextUrl(props.kind, props.library))
const downloadFilename = computed(() =>
  props.kind === 'author' ? 'missing-authors.txt' : 'missing-circles.txt',
)

async function loadPage(targetPage: number) {
  fetchController?.abort()
  fetchController = new AbortController()
  loading.value = true
  error.value = ''
  const query = new URLSearchParams({
    page: String(targetPage),
    size: String(PAGE_SIZE),
  })
  if (props.library && props.library !== 'all') query.set('library_id', props.library)
  try {
    const res = await listMissingProfiles(props.kind, query, fetchController.signal)
    if (!fetchController.signal.aborted) {
      rows.value = res.content
      page.value = targetPage
      totalPages.value = res.totalPages
      totalElements.value = res.totalElements
    }
  } catch (cause) {
    if (!fetchController.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!fetchController.signal.aborted) loading.value = false
  }
}

async function copyAll() {
  if (copying.value) return
  copying.value = true
  error.value = ''
  status.value = ''
  try {
    const text = await getMissingProfilesText(props.kind, props.library, lifecycle.signal)
    const count = text ? text.split('\n').filter(Boolean).length : 0
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
    } else {
      const box = document.createElement('textarea')
      box.value = text
      box.style.position = 'fixed'
      box.style.opacity = '0'
      document.body.appendChild(box)
      box.select()
      const ok = document.execCommand('copy')
      document.body.removeChild(box)
      if (!ok) throw new Error('clipboard unavailable')
    }
    status.value = t('creatorMissingCopied', { count })
  } catch {
    error.value = t('creatorMissingCopyFailed')
  } finally {
    copying.value = false
  }
}

watch(() => [props.kind, props.library], () => {
  void loadPage(0)
}, { immediate: true })
</script>

<template>
  <div class="cr-scrim" @click.self="emit('close')" @keydown.esc.stop="emit('close')">
    <div class="cr-dlg cr-missing-dlg" role="dialog" aria-modal="true" aria-labelledby="mp-title">
      <div class="cp-missing-head">
        <div>
          <h2 id="mp-title">
            {{ kind === 'author' ? t('creatorMissingAuthorsTitle') : t('creatorMissingCirclesTitle') }}
            <span class="meta">· {{ totalElements }}</span>
          </h2>
          <p class="sub">{{ t('creatorMissingSub') }}</p>
        </div>
        <div class="cp-missing-tools">
          <button
            type="button"
            class="cr-btn ghost cp-small-btn"
            :disabled="copying || totalElements === 0"
            @click="copyAll"
          >{{ t('creatorMissingCopy') }}</button>
          <a
            class="cr-btn primary cp-small-btn"
            :href="downloadHref"
            :download="downloadFilename"
          >{{ t('creatorMissingDownload') }}</a>
        </div>
      </div>

      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
      <p v-else-if="status" class="fr-message" role="status">{{ status }}</p>

      <p v-if="loading && !rows.length" class="fr-message" role="status">{{ t('loading') }}</p>
      <p v-else-if="!rows.length" class="fr-message">{{ t('creatorMissingEmpty') }}</p>

      <ul v-else class="cp-missing-list">
        <li v-for="item in rows" :key="item.name" class="cp-missing-row">
          <RouterLink
            class="cp-missing-name"
            :to="kind === 'author' ? authorRoute(item.name, library) : circleRoute(item.name, library)"
            @click="emit('close')"
          >
            <b>{{ item.name }}</b>
            <span v-if="item.aliases.length" class="meta"> · {{ item.aliases.join(' / ') }}</span>
          </RouterLink>
          <span class="meta">{{ t('bookCount', { count: item.booksCount }) }}</span>
        </li>
      </ul>

      <div class="foot cp-foot-split">
        <span class="cp-pager">
          <button
            type="button"
            class="cr-chip"
            :disabled="loading || page <= 0"
            @click="loadPage(page - 1)"
          >{{ t('previousPage') }}</button>
          <span class="meta">{{ t('pageOf', { page: page + 1, pages: Math.max(totalPages, 1) }) }}</span>
          <button
            type="button"
            class="cr-chip"
            :disabled="loading || page + 1 >= totalPages"
            @click="loadPage(page + 1)"
          >{{ t('nextPage') }}</button>
        </span>
        <button type="button" class="cr-btn ghost" @click="emit('close')">{{ t('creatorMissingClose') }}</button>
      </div>
    </div>
  </div>
</template>

<style scoped src="../../styles/creators.css"></style>
