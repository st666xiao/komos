<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import { listReadlists, readlistThumbnail, type ReadList } from '../api/readlists'
import CoverImage from '../components/catalog/CoverImage.vue'
import IndexLibrarySelect from '../components/shelf/IndexLibrarySelect.vue'
import ReadlistImportDialog from '../components/readlists/ReadlistImportDialog.vue'
import ReadlistPropertiesDialog from '../components/readlists/ReadlistPropertiesDialog.vue'
import { t } from '../i18n'
import { currentUser } from '../router'

const route = useRoute()
const router = useRouter()
const admin = computed(() => currentUser.value?.roles.includes('ADMIN'))
const creating = ref(false)
const importing = ref(false)

function openList(list: ReadList) {
  creating.value = false
  importing.value = false
  void router.push({ name: 'readlist', params: { id: list.id } })
}
const entries = ref<ReadList[]>([])
const total = ref(0)
const count = ref(0)
const page = ref(1)
const loading = ref(true)
const error = ref('')
let controller: AbortController | undefined
onUnmounted(() => controller?.abort())

const library = computed(() => typeof route.query.library === 'string' ? route.query.library : undefined)
watch([() => route.query.page, library], async ([value, libraryId]) => {
  controller?.abort()
  controller = new AbortController()
  const { signal } = controller
  const number = Number(value)
  page.value = Number.isSafeInteger(number) && number > 0 && number <= 100_000 ? number : 1
  loading.value = true
  error.value = ''
  try {
    const query = new URLSearchParams({ size: '24', page: String(page.value - 1) })
    if (libraryId) query.set('library_id', libraryId)
    const data = await listReadlists(query, signal)
    if (signal.aborted) return
    entries.value = data.content
    total.value = data.totalPages
    count.value = data.totalElements
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!signal.aborted) loading.value = false
  }
}, { immediate: true })
</script>

<template>
  <ReadlistImportDialog v-if="admin && importing" @close="importing = false" @created="openList" />
  <article v-else class="find-read">
    <header class="fr-section-head">
      <h1>{{ t('readingLists') }}</h1>
      <div class="fr-actions list-actions">
        <IndexLibrarySelect />
        <template v-if="admin">
          <button type="button" class="fr-button" @click="importing = true">导入 ComicRack 列表</button>
          <button type="button" class="fr-button primary" @click="creating = true">新建阅读列表</button>
        </template>
      </div>
    </header>
    <nav class="fr-actions index-tabs" :aria-label="t('browseCatalog')">
      <RouterLink class="fr-chip" :to="{ name: 'collections', query: { library } }">{{ t('collections') }}</RouterLink>
      <RouterLink class="fr-chip" aria-current="page" :to="{ name: 'readlists', query: { library } }">{{ t('indexReadlists') }}</RouterLink>
      <span v-if="!loading && !error" class="meta">{{ t('indexReadlistCount', { count }) }}</span>
    </nav>
    <ReadlistPropertiesDialog v-if="admin && creating" @close="creating = false" @saved="openList" />
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="loading" role="status">{{ t('loading') }}</p>
    <p v-else-if="!entries.length">{{ t('shelfEmpty') }}</p>
    <div v-else class="lists">
      <RouterLink v-for="list in entries" :key="list.id" class="fr-panel entry" :to="{ name: 'readlist', params: { id: list.id } }">
        <CoverImage :src="readlistThumbnail(list.id)" />
        <span>
          <b>{{ list.name }}</b>
          <span class="meta">{{ t('bookCount', { count: list.bookIds.length }) }}<template v-if="list.filtered"> · {{ t('catalogRestricted') }}</template></span>
          <span v-if="list.summary">{{ list.summary }}</span>
        </span>
      </RouterLink>
    </div>
    <nav v-if="!loading && !error && total > 1" class="fr-section fr-actions" :aria-label="t('paging')">
      <RouterLink v-if="page > 1" class="fr-button" :to="{ query: { ...route.query, page: page - 1 } }">{{ t('previousPage') }}</RouterLink>
      <span class="fr-button">{{ t('pageOf', { page, pages: total }) }}</span>
      <RouterLink v-if="page < total" class="fr-button" :to="{ query: { ...route.query, page: page + 1 } }">{{ t('nextPage') }}</RouterLink>
    </nav>
  </article>
</template>

<style scoped>
.list-actions { margin-inline-start: auto; }
.index-tabs { margin-block: 12px 16px; }
.index-tabs .meta { margin-inline-start: auto; }
.index-tabs [aria-current=page] { border-color: var(--ink); color: var(--hanko); }
.lists { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 300px), 1fr)); gap: calc(14px + var(--gap) - 16px); }
.entry { display: grid; grid-template-columns: 72px minmax(0, 1fr); gap: 14px; align-items: center; }
.entry:hover { border-color: var(--hanko); }
.entry b { display: block; font: 700 21px var(--serif); }
.entry span span { display: block; }
</style>
