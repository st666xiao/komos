<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { RouterLink } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  createCreatorAlias,
  getAliasSuggestions,
  listAuthors,
  listCircles,
  type CreatorKind,
} from '../../api/creators'
import { t } from '../../i18n'
import { authorRoute, circleRoute } from '../../lib/catalog'
import { pickDefaultCanonical } from '../../lib/creators'

interface CandidateItem {
  name: string
  booksCount: number
  reasons: string[]
  sharedCircle: boolean
  checked: boolean
}

const props = defineProps<{
  kind: CreatorKind
  name: string
  library?: string
}>()
const emit = defineEmits<{
  close: []
  merged: [canonical: string]
}>()

const loading = ref(true)
const saving = ref(false)
const error = ref('')
const items = ref<CandidateItem[]>([])
const canonical = ref('')
const manualInput = ref('')
const manualHits = ref<{ name: string; booksCount: number }[]>([])
const showHints = ref(false)
const lifecycle = new AbortController()
let searchController: AbortController | undefined
let searchTimer: number | undefined

onUnmounted(() => {
  lifecycle.abort()
  searchController?.abort()
  window.clearTimeout(searchTimer)
})

const checkedItems = computed(() => items.value.filter(item => item.checked))
const unsharedNames = computed(() =>
  items.value
    .filter(item => !item.checked && item.reasons.includes('different_circle'))
    .map(item => item.name),
)

function reasonText(reasons: string[]) {
  const labels = reasons.map(code => {
    if (code === 'same_circle') return t('creatorReasonSameCircle')
    if (code === 'same_author') return t('creatorReasonSameAuthor')
    if (code === 'similar_name') return t('creatorReasonSimilarName')
    if (code === 'different_circle') return t('creatorReasonDifferentCircle')
    if (code === 'ext_tag') return t('creatorReasonExtTag')
    if (code === 'manual') return t('creatorReasonManual')
    return code
  })
  return labels.join(' · ')
}

function chooseCanonical(name: string) {
  canonical.value = name
  const target = items.value.find(item => item.name === name)
  if (target) target.checked = true
}

function toggleChecked(item: CandidateItem) {
  if (item.name === canonical.value) return
  item.checked = !item.checked
}

function addManual(name = manualInput.value.trim(), booksCount = 0) {
  const trimmed = name.trim()
  if (!trimmed) return
  const existing = items.value.find(item => item.name === trimmed)
  if (existing) {
    existing.checked = true
  } else {
    items.value.push({
      name: trimmed,
      booksCount,
      reasons: ['manual'],
      sharedCircle: false,
      checked: true,
    })
  }
  manualInput.value = ''
  manualHits.value = []
  showHints.value = false
}

watch(manualInput, value => {
  window.clearTimeout(searchTimer)
  searchController?.abort()
  const needle = value.trim()
  if (!needle) {
    manualHits.value = []
    return
  }
  searchTimer = window.setTimeout(async () => {
    searchController = new AbortController()
    const query = new URLSearchParams({ search: needle, size: '8' })
    if (props.library && props.library !== 'all') query.set('library_id', props.library)
    try {
      const page = props.kind === 'author'
        ? await listAuthors(query, searchController.signal)
        : await listCircles(query, searchController.signal)
      const existing = new Set(items.value.map(item => item.name))
      manualHits.value = page.content
        .filter(row => !existing.has(row.name))
        .map(row => ({ name: row.name, booksCount: row.booksCount }))
      showHints.value = manualHits.value.length > 0
    } catch {
      // Ignore canceled autocomplete requests.
    }
  }, 150)
})

async function loadSuggestions() {
  loading.value = true
  error.value = ''
  try {
    const data = await getAliasSuggestions(props.kind, props.name, props.library, lifecycle.signal)
    if (lifecycle.signal.aborted) return
    const list: CandidateItem[] = [
      {
        name: data.canonical,
        booksCount: data.booksCount,
        reasons: [],
        sharedCircle: true,
        checked: true,
      },
      ...data.suggestions.map(item => ({
        name: item.name,
        booksCount: item.booksCount,
        reasons: item.reasons,
        sharedCircle: item.sharedCircle,
        checked: item.defaultChecked,
      })),
    ]
    items.value = list
    canonical.value = pickDefaultCanonical(list, data.canonical)
  } catch (cause) {
    if (!lifecycle.signal.aborted) error.value = describeApiError(cause)
  } finally {
    if (!lifecycle.signal.aborted) loading.value = false
  }
}

async function submitMerge() {
  if (saving.value || checkedItems.value.length < 2 || !canonical.value) return
  saving.value = true
  error.value = ''
  try {
    const target = canonical.value
    for (const item of checkedItems.value) {
      if (item.name === target) continue
      await createCreatorAlias(props.kind, item.name, target)
    }
    emit('merged', target)
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

void loadSuggestions()
</script>

<template>
  <div class="cr-scrim" @click.self="emit('close')" @keydown.esc.stop="emit('close')">
    <div class="cr-dlg" role="dialog" aria-modal="true" aria-labelledby="mg-title">
      <h2 id="mg-title">{{ t('creatorMergeTitle') }}</h2>
      <p class="sub">{{ kind === 'author' ? t('creatorMergeAuthorSub') : t('creatorMergeCircleSub') }}</p>

      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
      <p v-else-if="loading" class="fr-message" role="status">{{ t('loading') }}</p>

      <template v-else>
        <div class="cr-cand">
          <div v-for="item in items" :key="item.name" class="cr-cand-row">
            <input
              type="radio"
              name="creator-canonical"
              :checked="canonical === item.name"
              :aria-label="item.name + ' ' + t('creatorCanonicalTag')"
              @change="chooseCanonical(item.name)"
            >
            <input
              type="checkbox"
              :checked="item.checked"
              :disabled="item.name === canonical"
              :aria-label="item.name"
              @change="toggleChecked(item)"
            >
            <span>
              {{ item.name }}
              <span v-if="item.booksCount" class="meta">{{ t('bookCount', { count: item.booksCount }) }}</span>
            </span>
            <span v-if="item.name === canonical" class="canon">{{ t('creatorCanonicalTag') }}</span>
            <span v-else class="why">{{ reasonText(item.reasons) }}</span>
            <RouterLink
              class="meta"
              :to="kind === 'author' ? authorRoute(item.name, library) : circleRoute(item.name, library)"
              @click="emit('close')"
            >{{ t('creatorViewBooksLink') }}</RouterLink>
          </div>
        </div>

        <form class="row" @submit.prevent="addManual()">
          <div class="row-input-wrap">
            <input
              v-model="manualInput"
              type="text"
              :placeholder="kind === 'author' ? t('creatorManualAuthorPlaceholder') : t('creatorManualCirclePlaceholder')"
              :aria-label="kind === 'author' ? t('creatorManualAuthorPlaceholder') : t('creatorManualCirclePlaceholder')"
              @focus="showHints = manualHits.length > 0"
            >
            <div v-if="showHints && manualHits.length" class="cr-suggest-menu">
              <button
                v-for="hit in manualHits"
                :key="hit.name"
                type="button"
                @click="addManual(hit.name, hit.booksCount)"
              >
                <span>{{ hit.name }}</span>
                <span class="meta">{{ t('bookCount', { count: hit.booksCount }) }}</span>
              </button>
            </div>
          </div>
          <button type="submit" class="cr-btn ghost" :disabled="!manualInput.trim()">{{ t('creatorManualAdd') }}</button>
        </form>

        <p v-if="unsharedNames.length" class="warn">
          {{ t('creatorMergeWarnDifferentCircle', { names: unsharedNames.join('、') }) }}
        </p>

        <div class="foot">
          <button type="button" class="cr-btn ghost" :disabled="saving" @click="emit('close')">{{ t('cancel') }}</button>
          <button
            type="button"
            class="cr-btn primary"
            :disabled="saving || checkedItems.length < 2"
            @click="submitMerge"
          >{{ t('creatorMergeAction', { count: checkedItems.length }) }}</button>
        </div>
      </template>
    </div>
  </div>
</template>

<style scoped src="../../styles/creators.css"></style>
