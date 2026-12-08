<script setup lang="ts">
import { ref, watch } from 'vue'
import { RouterLink } from 'vue-router'
import { bookThumbnail } from '../../api/books'
import { searchSuggestions, type SearchDirectHit, type SearchWord } from '../../api/search'
import { seriesThumbnail } from '../../api/series'
import { t } from '../../i18n'
import { bookFormat, bookRoute, bookTitle, readable, seriesRoute, seriesTitle } from '../../lib/catalog'
import { parseTitleInfo } from '../../lib/title'
import CoverImage from '../catalog/CoverImage.vue'

const props = defineProps<{ query: string; active: boolean }>()
const emit = defineEmits<{ select: [query: string]; open: [] }>()
const direct = ref<SearchDirectHit[]>([])
const words = ref<SearchWord[]>([])
const menu = ref<HTMLElement>()
watch(() => [props.query, props.active] as const, ([raw, active], _, onCleanup) => {
  direct.value = []
  words.value = []
  const text = raw.trim()
  if (!active || !text || Array.from(text).length > 256) return
  const controller = new AbortController()
  const { signal } = controller
  const timer = window.setTimeout(async () => {
    try {
      const suggestions = await searchSuggestions(text, signal)
      if (signal.aborted) return
      direct.value = suggestions.direct
      words.value = suggestions.words
    } catch {
      // Suggestions are optional. The submitted query uses the normal search page.
    }
  }, 200)
  onCleanup(() => { clearTimeout(timer); controller.abort() })
})

function moveFocus(event: KeyboardEvent, step: 1 | -1) {
  if (event.isComposing || !menu.value?.getClientRects().length) return
  const options = [...menu.value.querySelectorAll<HTMLElement>('a, button')]
  const index = options.findIndex(option => option === document.activeElement)
  const next = index < 0 ? (step === 1 ? 0 : options.length - 1) : Math.max(0, Math.min(index + step, options.length - 1))
  const target = options[next]
  if (!target) return
  event.preventDefault()
  target.focus()
}
defineExpose({ moveFocus })

function title(hit: SearchDirectHit) {
  const overrides = hit.displayTitle ? { [hit.item.id]: { zh: hit.displayTitle } } : {}
  return hit.kind === 'series'
    ? seriesTitle(hit.item, { books: {}, series: overrides })
    : bookTitle(hit.item, { books: overrides, series: {} })
}

function details(hit: SearchDirectHit) {
  const authors = hit.kind === 'series' ? hit.item.booksMetadata.authors : hit.item.metadata.authors
  const tags = hit.kind === 'series' ? [...hit.item.metadata.tags, ...hit.item.booksMetadata.tags] : hit.item.metadata.tags
  const circle = tags.find(tag => /^(circle|group):/i.test(tag))?.replace(/^[^:]+:/, '').trim()
  const parsed = parseTitleInfo(hit.item.name)
  const creator = [...new Set(authors.map(author => author.name).filter(Boolean))].slice(0, 3).join(' · ')
    || circle || parsed?.group || parsed?.artist
  const format = hit.kind === 'series' ? t('bookCount', { count: hit.item.booksCount }) : bookFormat(hit.item)
  return [creator, format].filter(Boolean).join(' · ')
}
</script>

<template>
  <div v-if="direct.length || words.length" ref="menu" class="suggestions"
    @keydown.down="moveFocus($event, 1)" @keydown.up="moveFocus($event, -1)">
    <template v-if="direct.length">
      <h4>{{ t('searchDirect') }}</h4>
      <ul>
        <li v-for="hit in direct" :key="hit.kind + ':' + hit.item.id">
          <RouterLink class="suggestion-hit" :to="hit.kind === 'series' ? seriesRoute(hit.item.id) : bookRoute(hit.item.id)"
            @mousedown.prevent @click="emit('open')">
            <CoverImage class="suggestion-cover" :src="hit.kind === 'series' ? seriesThumbnail(hit.item.id) : bookThumbnail(hit.item.id)"
              :unread="hit.kind === 'book' && !hit.item.readProgress" eager />
            <b>{{ title(hit) }}</b>
            <span class="suggestion-badges">
              <span>{{ t(hit.kind === 'series' ? 'searchSeriesGroup' : 'searchBooksGroup') }}</span>
              <span v-if="hit.kind === 'book' && !readable(hit.item)" class="unreadable">{{ t('searchUnreadable') }}</span>
            </span>
            <small v-if="details(hit)">{{ details(hit) }}</small>
          </RouterLink>
        </li>
      </ul>
    </template>
    <template v-if="words.length">
      <h4>{{ t('searchWords') }}</h4>
      <ul :aria-label="t('searchSuggestions')">
        <li v-for="item in words" :key="item.query">
          <button type="button" @mousedown.prevent @click="emit('select', item.query)">
            {{ item.label }}<span aria-hidden="true">{{ t(item.kind === 'series' ? 'searchSeriesGroup' : 'searchTitleWord') }}</span>
          </button>
        </li>
      </ul>
    </template>
    <footer><span>{{ t('searchSuggestionKeys') }}</span><span>{{ t('searchSubmitKey') }}</span></footer>
  </div>
</template>

<style scoped>
.suggestions { z-index: 8; position: absolute; inset: calc(100% + 4px) 0 auto; max-height: min(65dvh, 440px); overflow: auto; text-align: start; border: 2px solid var(--ink); background: var(--paper); box-shadow: var(--shadow); }
.suggestions h4 { padding: 10px 12px 4px; color: var(--dim); font: 11px/1.5 var(--mono); letter-spacing: .2em; }
.suggestions ul { list-style: none; margin: 0; padding: 0; }
.suggestions button { display: flex; justify-content: space-between; align-items: baseline; gap: 8px; width: 100%; text-align: start; padding: 7px 12px; overflow-wrap: anywhere; }
.suggestions button span { flex: none; color: var(--dim); font: 11px/1.5 var(--mono); }
.suggestion-hit { display: grid; grid-template-columns: 30px minmax(0, 1fr) auto; grid-template-rows: auto auto; align-items: center; gap: 2px 10px; padding: 6px 12px; }
.suggestion-cover { grid-row: 1 / 3; width: 30px; border: 1px solid var(--line); }
.suggestion-hit b, .suggestion-hit small { min-width: 0; grid-column: 2; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.suggestion-hit b { font-size: 13px; }
.suggestion-hit small { color: var(--dim); }
.suggestion-badges { grid-area: 1 / 3 / 3; display: grid; justify-items: end; gap: 3px; color: var(--dim); font: 11px/1.5 var(--mono); }
.suggestion-badges span { border: 1px solid currentColor; padding-inline: 4px; white-space: nowrap; }
.suggestion-badges .unreadable { color: var(--error-text); }
.suggestions :is(a, button):is(:hover, :focus-visible) { background: var(--raised); box-shadow: inset 3px 0 var(--hanko); }
.suggestions footer { display: flex; justify-content: space-between; gap: 4px 12px; flex-wrap: wrap; border-top: 1px solid var(--line); padding: 7px 12px; color: var(--dim); font: 11px/1.5 var(--mono); }
</style>
