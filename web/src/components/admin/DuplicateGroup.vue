<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { allPages, deleteHashMatch, hashMatches, hashThumbnail, markHash, type HashGroup, type HashMatch, type HashTab } from '../../api/admin'
import { getBook, type Book } from '../../api/books'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { adminContext, writesUnavailable } from './context'

const props = defineProps<{ group: HashGroup; tab: HashTab }>()
const emit = defineEmits<{ changed: [message: string] }>()
const { libraries, settings } = inject(adminContext)!
const sample = ref<HashMatch[]>([])
const details = ref<HashMatch[]>()
const books = ref<Record<string, Book>>({})
const busy = ref(false)
const error = ref('')
const failedThumb = ref(false)
const confirmation = ref(false)
const access = new AbortController()
onUnmounted(() => access.abort())

async function loadBooks(matches: HashMatch[]) {
  const ids = [...new Set(matches.map(match => match.bookId))].filter(id => !books.value[id])
  for (let start = 0; start < ids.length; start += 4) {
    const rows = await Promise.all(ids.slice(start, start + 4).map(id => getBook(id, access.signal)))
    if (access.signal.aborted) return
    for (const book of rows) books.value[book.id] = book
  }
}
watch(() => props.group.matchCount, async () => {
  if (!props.group.matchCount) return
  try {
    sample.value = (await hashMatches(props.group.hash, 0, access.signal, 4)).content
    await loadBooks(sample.value)
  } catch (cause) { if (!access.signal.aborted) error.value = describeApiError(cause) }
}, { immediate: true })

async function expand(forDeletion = false) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const matches = await allPages(page => hashMatches(props.group.hash, page, access.signal))
    await loadBooks(matches)
    if (access.signal.aborted) return
    details.value = matches
    confirmation.value = forDeletion
  } catch (cause) { if (!access.signal.aborted) error.value = describeApiError(cause) }
  finally { busy.value = false }
}

const gate = computed(() => writesUnavailable(settings.value?.allowFileWrites))
const deleteReason = computed(() => gate.value || (!props.group.matchCount ? t('adminNoOccurrences')
  : libraries.value?.some(library => library.allowFileWrites && !library.unavailable) ? '' : t('adminNoWritableLibraries')))
const planned = computed(() => (details.value ?? []).filter(match => {
  if (deleteReason.value) return false
  const book = books.value[match.bookId]
  if (!book || book.media.mediaType !== 'application/zip' || book.media.pagesCount <= 1) return false
  return libraries.value?.some(library => library.id === book.libraryId && library.allowFileWrites && !library.unavailable)
}).sort((a, b) => a.bookId.localeCompare(b.bookId) || b.pageNumber - a.pageNumber))

async function mark(action: Exclude<HashTab, 'unknown'>) {
  if (action === 'DELETE_AUTO' && !window.confirm(t('adminMarkAdConfirm'))) return
  busy.value = true
  error.value = ''
  try { await markHash(props.group, action); emit('changed', t('adminHashMarked')) }
  catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}

async function remove() {
  busy.value = true
  error.value = ''
  let deleted = 0
  try {
    // Remove later pages first to keep the remaining page numbers stable.
    for (const match of planned.value) {
      if (deleteReason.value) break
      const updated = await getBook(match.bookId)
      if (updated.media.pagesCount <= 1) continue
      await deleteHashMatch(props.group.hash, match)
      const result = await getBook(match.bookId)
      if (result.media.pagesCount === updated.media.pagesCount - 1) deleted++
    }
    confirmation.value = false
    details.value = undefined
    emit('changed', t('adminDeletedPages', { count: deleted }))
  } catch (cause) {
    error.value = t('adminPartialDelete', { count: deleted }) + ' ' + describeApiError(cause)
    confirmation.value = false
    // Refresh the target candidates before any retry.
    details.value = undefined
  } finally { busy.value = false }
}

const visible = computed(() => details.value ?? sample.value)
</script>

<template>
  <article class="admin-dupe" :data-hash="group.hash">
    <div class="admin-hash-image">
      <img v-if="!failedThumb && group.matchCount" :src="hashThumbnail(group.hash, tab === 'unknown')"
        :alt="t('adminHashThumbnail')" loading="lazy" @error="failedThumb = true">
      <span>×{{ group.matchCount }}</span>
    </div>
    <div>
      <b>{{ t('adminHashOccurrences', { count: group.matchCount }) }}</b>
      <ul v-if="visible.length" class="admin-hash-books">
        <li v-for="match in visible" :key="match.bookId + ':' + match.pageNumber">
          <RouterLink class="admin-link" :to="{ name: 'book', params: { id: match.bookId } }">{{ books[match.bookId]?.name ?? match.url.split('/').at(-1) }}</RouterLink>
          <small class="admin-meta">{{ t('adminPageNumber', { page: match.pageNumber }) }}</small>
        </li>
      </ul>
      <button v-if="!details && group.matchCount > sample.length && sample.length" class="admin-link" :disabled="busy" @click="expand()">{{ t('adminAllMatches') }} →</button>
      <p v-if="deleteReason" class="admin-meta">{{ deleteReason }}</p>
      <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
    </div>
    <div class="admin-actions">
      <button class="admin-btn small danger" :disabled="busy || !!deleteReason" @click="expand(true)">{{ t('adminDeletePages') }}</button>
      <button v-if="tab !== 'DELETE_AUTO'" class="admin-btn small" :disabled="busy" @click="mark('DELETE_AUTO')">{{ t('adminMarkAd') }}</button>
      <button v-if="tab !== 'DELETE_MANUAL'" class="admin-btn small" :disabled="busy" @click="mark('DELETE_MANUAL')">{{ t('adminMarkManual') }}</button>
      <button v-if="tab !== 'IGNORE'" class="admin-btn small" :disabled="busy" @click="mark('IGNORE')">{{ t('adminIgnore') }}</button>
    </div>
    <div v-if="confirmation" class="admin-danger-zone admin-dupe-confirm">
      <p>{{ t('adminDeletePageConfirm', { count: planned.length, skipped: (details?.length ?? 0) - planned.length }) }}</p>
      <ul class="admin-hash-books">
        <li v-for="match in details" :key="match.bookId + ':' + match.pageNumber">
          {{ books[match.bookId]?.name }} · {{ t('adminPageNumber', { page: match.pageNumber }) }}
          <span v-if="!planned.includes(match)" class="admin-meta">{{ t('adminWillSkip') }}</span>
        </li>
      </ul>
      <div class="admin-actions">
        <button class="admin-btn danger" :disabled="busy || !planned.length" @click="remove">{{ t('adminConfirmDeletePages') }}</button>
        <button class="admin-btn" :disabled="busy" @click="confirmation = false">{{ t('adminCancel') }}</button>
      </div>
    </div>
  </article>
</template>
