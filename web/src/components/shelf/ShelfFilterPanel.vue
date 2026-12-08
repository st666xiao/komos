<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { t } from '../../i18n'
import type { FacetDimension, FacetOption, SeriesFacets } from '../../api/series-facets'
import { facetKey, facetLabel, hasMode, shelfDimensions, validYear, type ModeDimension, type ShelfFilters, type ShelfPick } from '../../lib/shelf-filters'

const props = defineProps<{
  filters: ShelfFilters
  result?: SeriesFacets
  title: string
  total: number
  admin: boolean
  saving: boolean
  notice: string
  error: string
  books?: boolean
  bookDimensions?: FacetDimension[]
  showReadFavorites?: boolean
  collectionLibraries?: { id: string; name: string }[]
  showSave?: boolean
}>()

const emit = defineEmits<{
  close: []
  clear: []
  save: []
  pick: [ShelfPick]
  mode: [ModeDimension, boolean]
  year: ['from' | 'to', string]
  read: [status: string]
  readFavorites: []
}>()

const closeButton = ref<HTMLButtonElement>()
onMounted(() => closeButton.value?.focus({ preventScroll: true }))
const find = reactive<Partial<Record<FacetDimension, string>>>({})
const searchPlaceholders: Partial<Record<FacetDimension, string>> = { publisher: '找出版社', tag: '找标签', author: '找作者或社团' }
const staticOptions: Partial<Record<FacetDimension, FacetOption['value'][]>> = {
  seriesStatus: ['ONGOING', 'ENDED', 'ABANDONED', 'HIATUS'],
  ageRating: ['0', '12', '16', '18', null],
  format: ['CBZ', 'PDF', 'EPUB', 'RAR'],
  complete: ['true'],
  coverAnimation: ['true'],
  oneShot: ['true', 'false'],
  deleted: ['true'],
  mediaStatus: ['READY', 'UNKNOWN', 'OUTDATED', 'ERROR', 'UNSUPPORTED'],
}
const groups = (Object.keys(shelfDimensions) as FacetDimension[]).filter(dimension => !['complete', 'coverAnimation'].includes(dimension))
const bookGroups: FacetDimension[] = ['tag', 'author', 'format', 'mediaStatus', 'oneShot', 'deleted']
const shownGroups = computed(() => props.books
  ? props.bookDimensions ?? bookGroups
  : groups.filter(dimension =>
    (dimension !== 'sharingLabel' || props.admin) && (dimension !== 'libraryId' || props.collectionLibraries)))
const countLabel = computed(() => t(props.books ? 'shelfShowBooks' : 'shelfShowSeries', { count: props.total }))
const others: FacetDimension[] = ['complete', 'coverAnimation']

function label(dimension: FacetDimension, value: FacetOption['value']) {
  if (dimension === 'libraryId') return props.collectionLibraries?.find(library => library.id === value)?.name ?? String(value)
  return facetLabel(dimension, value)
}

function options(dimension: FacetDimension) {
  const keyed = new Map<string, FacetOption>()
  if (dimension === 'libraryId') {
    for (const { id } of props.collectionLibraries ?? []) keyed.set(facetKey(id), { value: id })
  }
  const choices = dimension === 'format' && props.books ? ['CBZ', 'CBR', 'PDF', 'EPUB'] : staticOptions[dimension] ?? []
  for (const value of choices) keyed.set(facetKey(value), { value })
  for (const option of props.result?.facets[dimension] ?? []) keyed.set(facetKey(option.value), option)
  for (const { value } of props.filters.picks.filter(pick => pick.dimension === dimension)) {
    if (!keyed.has(facetKey(value))) keyed.set(facetKey(value), { value })
  }
  const query = find[dimension]?.trim().toLocaleLowerCase()
  return [...keyed.values()].filter(option => !query || label(dimension, option.value).toLocaleLowerCase().includes(query))
}

function state(dimension: FacetDimension, value: FacetOption['value']) {
  return props.filters.picks.find(pick => pick.dimension === dimension && facetKey(pick.value) === facetKey(value))
}

function changeYear(key: 'from' | 'to', event: Event) {
  const input = event.target as HTMLInputElement
  const value = validYear(input.value)
  input.value = value
  emit('year', key, value)
}
</script>

<template>
  <button class="shelf-filter-scrim" type="button" :aria-label="t('shelfFilterScrim')" tabindex="-1" @click="emit('close')" />
  <aside class="shelf-filter" :aria-label="t('shelfFilters')" @keydown.esc="emit('close')">
    <header>
      <span class="grip" aria-hidden="true" />
      <h2>{{ t('shelfFilters') }}</h2><span class="meta">{{ t(books ? 'bookCount' : 'seriesCount', { count: total }) }}</span>
      <button ref="closeButton" type="button" class="fr-button close" :aria-label="t('shelfCloseFilters')" @click="emit('close')">×</button>
    </header>

    <div class="filter-body">
      <section v-if="collectionLibraries" class="filter-group">
        <h3>{{ t('readStatus') }}</h3>
        <select :aria-label="t('readStatus')" :value="Array.isArray(filters.read) ? filters.read[0] ?? '' : filters.read"
          @change="emit('read', ($event.target as HTMLSelectElement).value)">
          <option value="">{{ t('filterAny') }}</option>
          <option value="UNREAD">{{ t('unread') }}</option>
          <option value="IN_PROGRESS">{{ t('reading') }}</option>
          <option value="READ">{{ t('read') }}</option>
        </select>
      </section>
      <section v-if="showReadFavorites" class="filter-group">
        <button type="button" class="fr-chip" :aria-pressed="Boolean(filters.hideReadExceptFavorites)"
          @click="emit('readFavorites')">{{ t('wallHideReadExceptFavorites') }}</button>
      </section>
      <p v-if="error" role="alert">{{ error }}</p>
      <section v-for="dimension in shownGroups" :key="dimension" class="filter-group">
        <h3>
          {{ shelfDimensions[dimension] }}
          <small v-if="dimension === 'sharingLabel'" class="meta">管理员</small>
          <span v-if="hasMode(dimension)" class="mode">
            <button type="button" :aria-pressed="!filters.all.includes(dimension)" @click="emit('mode', dimension, false)">任一</button>
            <button type="button" :aria-pressed="filters.all.includes(dimension)" @click="emit('mode', dimension, true)">全部</button>
          </span>
        </h3>
        <template v-if="dimension === 'releaseYear'">
          <div class="year-range">
            <input aria-label="发行起始年份" inputmode="numeric" maxlength="4" placeholder="从 1990" :value="filters.from" @change="changeYear('from', $event)" @keydown.enter.prevent="($event.target as HTMLInputElement).blur()">
            <span aria-hidden="true">—</span>
            <input aria-label="发行结束年份" inputmode="numeric" maxlength="4" placeholder="到 2026" :value="filters.to" @change="changeYear('to', $event)" @keydown.enter.prevent="($event.target as HTMLInputElement).blur()">
          </div>
          <span v-if="result?.facets.releaseYear?.length" class="year-counts meta">
            <span v-for="option in result.facets.releaseYear" :key="facetKey(option.value)" :class="{ zero: option.count === 0 }">{{ option.value }} · {{ option.count }}</span>
          </span>
        </template>
        <template v-else>
          <input v-if="searchPlaceholders[dimension]" v-model="find[dimension]" type="search"
            :aria-label="searchPlaceholders[dimension]" :placeholder="searchPlaceholders[dimension]">
          <div class="option-chips">
            <button v-for="option in options(dimension)" :key="facetKey(option.value)" type="button" class="fr-chip"
              :class="{ zero: option.count === 0, excluded: state(dimension, option.value)?.exclude }"
              :aria-pressed="Boolean(state(dimension, option.value))"
              :title="state(dimension, option.value)?.exclude ? '不含' : typeof option.value === 'object' ? option.value?.role : undefined"
              @click="emit('pick', { dimension, value: option.value })">
              {{ label(dimension, option.value) }} <b v-if="option.count !== undefined">{{ option.count }}</b>
            </button>
          </div>
        </template>
      </section>
      <section v-if="!books" class="filter-group">
        <h3>其他</h3>
        <div class="option-chips">
          <button v-for="dimension in others" :key="dimension" class="fr-chip" type="button"
            :aria-pressed="Boolean(state(dimension, 'true'))" :class="{ zero: !options(dimension)[0]?.count }"
            @click="emit('pick', { dimension, value: 'true' })">
            {{ shelfDimensions[dimension] }} <b>{{ options(dimension)[0]?.count ?? 0 }}</b>
          </button>
        </div>
      </section>
      <button v-if="showSave" class="fr-button save" type="button" :disabled="saving" @click="emit('save')">存为「{{ title }}」的默认筛选（只对我）</button>
      <p v-if="notice" class="meta" role="status">{{ notice }}</p>
    </div>
    <footer>
      <button type="button" class="fr-button" @click="emit('clear')">{{ t('shelfClearFilters') }}</button>
      <button type="button" class="fr-button primary" @click="emit('close')">{{ countLabel }}</button>
    </footer>
  </aside>
</template>

<style scoped>
.shelf-filter {
  min-width: 0; position: sticky; top: 80px; align-self: start;
  display: flex; flex-direction: column; max-height: calc(100dvh - 96px);
  border: 1px solid var(--ink); background: var(--raised); box-shadow: var(--shadow);
}
header, footer { display: flex; align-items: center; gap: 10px; padding: 9px 12px; }
header { border-bottom: 2px solid var(--ink); }
h2 { font: 700 22px var(--serif); }
.close { margin-inline-start: auto; padding: 1px 10px; }
footer { border-top: 1px solid var(--line); justify-content: flex-end; }
.filter-body { overflow-y: auto; padding: 0 12px 10px; overscroll-behavior: contain; }
.filter-group { padding: 8px 0; border-bottom: 1px solid var(--line); }
h3 { display: flex; align-items: center; gap: 6px; font: 700 14px var(--serif); margin: 0 0 5px; }
.mode { display: inline-flex; margin-inline-start: auto; border: 1px solid var(--line); border-radius: var(--btn-radius); }
.mode button { padding: 2px 7px; font-size: 12px; }
.mode button:first-child { border-start-start-radius: max(0px, calc(var(--btn-radius) - 1px)); border-end-start-radius: max(0px, calc(var(--btn-radius) - 1px)); }
.mode button:last-child { border-start-end-radius: max(0px, calc(var(--btn-radius) - 1px)); border-end-end-radius: max(0px, calc(var(--btn-radius) - 1px)); }
.mode [aria-pressed=true] { background: var(--ink); color: var(--paper); }
input, select { width: 100%; min-width: 0; border: 1px solid var(--line); color: var(--ink); background: var(--paper); padding: 4px 7px; margin-bottom: 4px; }
.option-chips, .year-counts { display: flex; flex-wrap: wrap; gap: 4px; }
.option-chips button { min-width: 0; overflow-wrap: anywhere; }
.option-chips .zero:not([aria-pressed=true]), .year-counts .zero { color: var(--dim); opacity: .66; }
.option-chips .excluded { color: var(--hanko); text-decoration: line-through; border-style: dashed; }
.year-range { display: flex; align-items: baseline; gap: 5px; }
.year-counts { max-height: 3.6em; overflow: auto; }
.save { margin-top: 10px; width: 100%; text-align: start; }
.shelf-filter-scrim, .grip { display: none; }
@media (max-width: 760px) {
  .shelf-filter-scrim { display: block; position: fixed; inset: 0; z-index: 30; background: rgb(0 0 0 / .45); }
  .shelf-filter { position: fixed; inset: auto 0 0; z-index: 31; max-height: min(82dvh, 680px); border-radius: 14px 14px 0 0; }
  .grip { display: block; position: absolute; top: 4px; left: calc(50% - 17px); width: 34px; height: 3px; border-radius: 3px; background: var(--line); }
  footer { padding-bottom: max(9px, env(safe-area-inset-bottom)); }
}
</style>
