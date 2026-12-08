<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import { describeApiError } from '../../api/client'
import {
  bindExternal,
  describeExtError,
  externalComments,
  externalDetails,
  externalLink,
  matchExternal,
  refreshExternal,
  unbindExternal,
  type ExternalComments,
  type ExternalEntry,
  type ExternalSource,
} from '../../api/ext'
import { t } from '../../i18n'
import { candidateBindRef } from '../../lib/g7c'
import { externalFetchAge } from '../../lib/p2c-detail'
import BangumiPanel from './BangumiPanel.vue'

const props = defineProps<{
  bookId?: string
  bookTitle?: string
  bookPages?: number
  seriesId: string
  booksCount?: number
  admin: boolean
}>()
const controller = new AbortController()
const { signal } = controller
onUnmounted(() => controller.abort())

const sources = [
  { id: 'ehentai', name: 'E 站', scale: 5, target: props.bookId, placeholder: 'extBindPlaceholderEhentai' },
  { id: 'dlsite', name: 'DLsite', scale: 5, target: props.bookId, placeholder: 'extBindPlaceholderDlsite' },
  { id: 'bangumi', name: 'Bangumi', scale: 10, target: props.seriesId, placeholder: 'extBindPlaceholderBangumi' },
] as const

const results = ref<Partial<Record<ExternalSource, ExternalEntry>>>({})
const shown = computed(() => sources.flatMap(source => {
  const entry = results.value[source.id]
  if (!entry) return []
  return [{
    ...source, entry, age: externalFetchAge(entry.fetched_at),
    newer: source.id === 'ehentai' ? newerGallery(entry) : undefined,
  }]
}))
const comments = ref<ExternalComments>()
const opened = ref(false)
const busy = ref(false)
const error = ref('')

const cardBusy = ref<Partial<Record<ExternalSource, 'match' | 'bind' | 'refresh' | 'unbind'>>>({})
const cardBindOpen = ref<Partial<Record<ExternalSource, boolean>>>({})
const cardBindInput = ref<Partial<Record<ExternalSource, string>>>({})
const cardSearchOpen = ref<Partial<Record<ExternalSource, boolean>>>({})
const cardSearchInput = ref<Partial<Record<ExternalSource, string>>>({})
const cardCanUndo = ref<Partial<Record<ExternalSource, boolean>>>({})
const cardConfirmUnbind = ref<Partial<Record<ExternalSource, boolean>>>({})
const cardErrors = ref<Partial<Record<ExternalSource, string>>>({})

for (const source of sources) {
  if (!source.target) continue
  void externalDetails(source.id, source.target, signal).then(data => {
    if (!signal.aborted && data && typeof data.matched === 'boolean') results.value[source.id] = data
  })
}

function tags(source: ExternalEntry) {
  return [...new Set([
    ...(source.genres ?? []),
    ...(source.tags ?? []).map(tag => tag.value_zh || tag.display || tag.name || tag.value || ''),
  ].filter(Boolean))]
}

function newerGallery(entry: ExternalEntry) {
  const version = entry.newer_version
  const gid = Number(version?.gid ?? entry.current_gid)
  const token = version?.token ?? entry.current_key
  if (!Number.isSafeInteger(gid) || gid <= 0 || gid === Number(entry.gid) || !token || !/^[a-z0-9]+$/i.test(token)) return
  const url = externalLink(version?.url) ?? `https://e-hentai.org/g/${gid}/${token}/`
  return { url, posted: version?.posted, pages: version?.pages }
}

async function toggleComments() {
  if (!props.bookId) return
  opened.value = !opened.value
  if (!opened.value || comments.value || busy.value) return
  busy.value = true
  error.value = ''
  const gid = results.value.ehentai?.gid
  try {
    const data = await externalComments(props.bookId, signal)
    if (gid === results.value.ehentai?.gid) comments.value = data
  } catch (cause) {
    if (!signal.aborted) error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

async function runCardAction(
  source: ExternalSource,
  target: string | undefined,
  action: 'match' | 'bind' | 'refresh' | 'unbind',
  task: () => Promise<ExternalEntry>,
) {
  if (!target || cardBusy.value[source]) return
  cardBusy.value[source] = action
  cardErrors.value[source] = ''
  try {
    const next = await task()
    if (signal.aborted || typeof next?.matched !== 'boolean') return
    if (source === 'ehentai' && (action === 'unbind' || next.gid !== results.value.ehentai?.gid)) {
      opened.value = false
      comments.value = undefined
      error.value = ''
    }
    results.value[source] = next
    if (action === 'bind' || (action === 'match' && next.matched)) {
      cardBindOpen.value[source] = false
      cardBindInput.value[source] = ''
      cardSearchOpen.value[source] = false
      if (source !== 'bangumi') cardCanUndo.value[source] = true
    }
    if (action === 'unbind') {
      cardConfirmUnbind.value[source] = false
      cardCanUndo.value[source] = false
    }
  } catch (cause) {
    if (!signal.aborted) cardErrors.value[source] = describeExtError(cause)
  } finally {
    delete cardBusy.value[source]
  }
}

function handleCardMatch(source: ExternalSource, target: string | undefined) {
  cardConfirmUnbind.value[source] = false
  if (source === 'bangumi') {
    void runCardAction(source, target, 'match', () => matchExternal(source, target!))
    return
  }
  if (!cardSearchOpen.value[source]) {
    cardSearchInput.value[source] ??= props.bookTitle ?? ''
    cardBindOpen.value[source] = false
    cardSearchOpen.value[source] = true
  }
}

function searchCard(source: ExternalSource, target: string | undefined) {
  const title = cardSearchInput.value[source]?.trim()
  if (!title) return
  void runCardAction(source, target, 'match', () => matchExternal(source, target!, title))
}

function handleCardRefresh(source: ExternalSource, target: string | undefined) {
  cardConfirmUnbind.value[source] = false
  void runCardAction(source, target, 'refresh', () => refreshExternal(source, target!))
}

function handleCardBind(source: ExternalSource, target: string | undefined, value = cardBindInput.value[source] ?? '') {
  const val = value.trim()
  if (!val) return
  void runCardAction(source, target, 'bind', () => bindExternal(source, target!, val))
}

function handleCardUnbind(source: ExternalSource, target: string | undefined) {
  void runCardAction(source, target, 'unbind', () => unbindExternal(source, target!))
}
</script>

<template>
  <section v-if="shown.length" class="fr-section" :aria-label="t('externalSources')">
    <header v-if="bookId" class="fr-section-head">
      <h2>{{ t('externalSources') }}</h2>
      <RouterLink v-if="admin" class="ext-match-link" to="/admin/match">
        {{ t('extIdleMatchLink') }}
      </RouterLink>
    </header>
    <BangumiPanel
      v-if="!bookId && results.bangumi"
      :entry="results.bangumi"
      :books-count="booksCount ?? 0"
      :series-id="seriesId"
      :admin="admin"
      @updated="entry => { results.bangumi = entry }"
    />
    <div v-else class="sources" :class="{ 'series-source': !bookId }">
      <article v-for="source in shown" :key="source.id" class="fr-panel ext-card" :data-source="source.id">
        <div class="source-heading">
          <span class="kicker">{{ source.name }}</span>
          <strong v-if="source.entry.matched && source.entry.rating != null">{{ source.entry.rating }} <small>/ {{ source.scale }}</small></strong>
        </div>
        <template v-if="source.entry.matched">
          <div v-if="source.newer" class="ext-newer">
            <div>
              <span class="fr-chip">{{ t('extNewVersion') }}</span>
              <span>{{ t('extNewGallery') }}</span>
              <span v-if="source.newer.posted">{{ t('extNewPosted', { date: source.newer.posted }) }}</span>
              <span v-if="source.newer.pages">
                {{ t('pagesCount', { count: source.newer.pages }) }}
                <template v-if="bookPages">{{ t('extCurrentPages', { count: bookPages }) }}</template>
              </span>
            </div>
            <div class="ext-version-actions">
              <a class="fr-button" :href="source.newer.url" target="_blank" rel="noopener noreferrer">{{ t('extViewNewVersion') }}</a>
              <button v-if="admin" type="button" class="fr-button" :disabled="Boolean(cardBusy[source.id])"
                @click="handleCardBind(source.id, source.target, source.newer?.url)">{{ t('extBindNewVersion') }}</button>
            </div>
          </div>
          <h3>
            <a v-if="externalLink(source.entry.url)" :href="externalLink(source.entry.url)" target="_blank" rel="noopener noreferrer">
              {{ source.entry.display_title?.zh || source.entry.title_cn || source.entry.title || source.name }} ↗
            </a>
            <template v-else>{{ source.entry.display_title?.zh || source.entry.title_cn || source.entry.title || source.name }}</template>
          </h3>
          <p v-if="source.entry.dl_count != null" class="meta">{{ t('scoreSales') }} · {{ source.entry.dl_count }}</p>
          <p v-if="source.entry.summary" class="source-summary">{{ source.entry.summary }}</p>
          <div v-if="tags(source.entry).length" class="fr-tags source-tags">
            <span v-for="tag in tags(source.entry)" :key="tag" class="external-tag">{{ tag }}</span>
          </div>
          <button v-if="source.id === 'ehentai'" type="button" class="fr-chip comments-button" :aria-expanded="opened" @click="toggleComments">
            {{ t(opened ? 'extCloseComments' : 'extComments') }}
          </button>
          <div v-if="source.id === 'ehentai' && opened" class="comments">
            <p v-if="busy" role="status">{{ t('loading') }}</p>
            <p v-else-if="error" role="alert">{{ error }}</p>
            <p v-else-if="!comments?.comments?.length">{{ t('extEmptyComments') }}</p>
            <div v-for="(comment, index) in comments?.comments" :key="index" class="comment">
              <b>{{ comment.user }}</b> <span v-if="comment.score" class="meta">{{ comment.score }}</span>
              <p>{{ comment.text }}</p>
            </div>
          </div>
        </template>
        <p v-else class="meta">{{ t('extUnmatchedLabel') }}</p>

        <div v-if="source.age || source.entry.stale" class="ext-cache meta">
          <span v-if="source.age">{{ t('extFetchedAge', source.age) }}</span>
          <span v-if="source.entry.stale" class="ext-stale">{{ t('extPossiblyStale') }}</span>
          <button v-if="source.entry.stale && admin" type="button" class="fr-text-link" :disabled="Boolean(cardBusy[source.id])"
            @click="handleCardRefresh(source.id, source.target)">{{ t('extRetryDetails') }}</button>
        </div>
        <div v-if="admin && source.target" class="ext-card-actions">
          <button type="button" class="fr-chip" :disabled="Boolean(cardBusy[source.id])" :aria-expanded="cardSearchOpen[source.id]"
            @click="handleCardMatch(source.id, source.target)">
            {{ cardBusy[source.id] === 'match' ? t('extActionWorking') : t('extActionRematch') }}
          </button>
          <button
            type="button"
            class="fr-chip"
            :disabled="Boolean(cardBusy[source.id])"
            :aria-expanded="Boolean(cardBindOpen[source.id])"
            @click="cardBindOpen[source.id] = !cardBindOpen[source.id]; cardConfirmUnbind[source.id] = false; cardSearchOpen[source.id] = false"
          >
            {{ t('extActionRebind') }}
          </button>
          <button
            v-if="source.entry.matched"
            type="button"
            class="fr-chip"
            :disabled="Boolean(cardBusy[source.id])"
            @click="handleCardRefresh(source.id, source.target)"
          >
            {{ cardBusy[source.id] === 'refresh' ? t('extActionWorking') : t('extActionRefresh') }}
          </button>
          <template v-if="source.entry.matched">
            <button v-if="cardCanUndo[source.id]" type="button" class="fr-chip" :disabled="Boolean(cardBusy[source.id])"
              @click="handleCardUnbind(source.id, source.target)">{{ t('extUndoDetailBind') }}</button>
            <button
              v-if="!cardConfirmUnbind[source.id]"
              type="button"
              class="fr-chip danger"
              :disabled="Boolean(cardBusy[source.id])"
              @click="cardConfirmUnbind[source.id] = true; cardBindOpen[source.id] = false; cardSearchOpen[source.id] = false"
            >
              {{ t('extActionUnbind') }}
            </button>
            <template v-else>
              <button
                type="button"
                class="fr-chip danger"
                :disabled="Boolean(cardBusy[source.id])"
                @click="handleCardUnbind(source.id, source.target)"
              >
                {{ cardBusy[source.id] === 'unbind' ? t('extActionWorking') : t('extActionConfirmUnbind') }}
              </button>
              <button
                type="button"
                class="fr-chip"
                :disabled="Boolean(cardBusy[source.id])"
                @click="cardConfirmUnbind[source.id] = false"
              >
                {{ t('extActionCancel') }}
              </button>
            </template>
          </template>
        </div>

        <template v-if="admin && cardSearchOpen[source.id]">
          <form class="ext-bind-form" @submit.prevent="searchCard(source.id, source.target)">
            <input v-model="cardSearchInput[source.id]" type="text" maxlength="200" :aria-label="t('extSearchTitle')"
              :placeholder="t('extSearchTitle')" :disabled="Boolean(cardBusy[source.id])">
            <button type="submit" class="fr-button primary" :disabled="Boolean(cardBusy[source.id]) || !cardSearchInput[source.id]?.trim()">
              {{ cardBusy[source.id] === 'match' ? t('extActionWorking') : t('search') }}
            </button>
            <button type="button" class="fr-button" :disabled="Boolean(cardBusy[source.id])"
              @click="cardSearchOpen[source.id] = false">{{ t('extActionCancel') }}</button>
          </form>
          <ul v-if="source.entry.candidates?.length" class="ext-candidates">
            <li v-for="(candidate, index) in source.entry.candidates" :key="index">
              <span>{{ candidate.title_cn || candidate.title || candidateBindRef(source.id, candidate) }}</span>
              <button type="button" class="fr-chip" :disabled="Boolean(cardBusy[source.id]) || !candidateBindRef(source.id, candidate)"
                @click="handleCardBind(source.id, source.target, candidateBindRef(source.id, candidate))">{{ t('extBindDetailCandidate') }}</button>
            </li>
          </ul>
        </template>

        <form v-if="admin && cardBindOpen[source.id]" class="ext-bind-form" @submit.prevent="handleCardBind(source.id, source.target)">
          <input
            v-model="cardBindInput[source.id]"
            type="text"
            :placeholder="t(source.placeholder)"
            :aria-label="t(source.placeholder)"
            :disabled="Boolean(cardBusy[source.id])"
          >
          <button
            type="submit"
            class="fr-button primary ext-bind-submit"
            :disabled="Boolean(cardBusy[source.id]) || !(cardBindInput[source.id] ?? '').trim()"
          >
            {{ cardBusy[source.id] === 'bind' ? t('extActionWorking') : t('extActionBind') }}
          </button>
          <button
            type="button"
            class="fr-button"
            :disabled="Boolean(cardBusy[source.id])"
            @click="cardBindOpen[source.id] = false"
          >
            {{ t('extActionCancel') }}
          </button>
        </form>

        <p v-if="cardErrors[source.id]" class="fr-message ext-card-error" role="alert">{{ cardErrors[source.id] }}</p>
      </article>
    </div>
  </section>
</template>

<style scoped>
.sources { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; }
.series-source { grid-template-columns: minmax(0, 1fr); }
.fr-panel { overflow-wrap: anywhere; display: flex; flex-direction: column; }
.ext-match-link { margin-inline-start: auto; font: 12px var(--mono); color: var(--dim); text-decoration: underline; text-underline-offset: 3px; }
.ext-match-link:hover { color: var(--hanko); }
.source-heading { display: flex; justify-content: space-between; align-items: baseline; gap: 6px; margin-bottom: 8px; }
.source-heading strong { color: var(--hanko); font: 22px var(--serif); }
.source-heading small { font: 11px var(--mono); color: var(--dim); }
.source-summary { margin-top: 8px; white-space: pre-line; }
.source-tags { margin-top: 8px; }
.external-tag { border: 1px solid var(--line); padding: 2px 6px; font-size: 12px; }
.comments-button, .comments { margin-top: 10px; }
.comment { border-top: 1px solid var(--line); padding-block: 6px; white-space: pre-line; }
.ext-card-actions { display: flex; flex-wrap: wrap; gap: 6px; margin-top: auto; padding-top: 12px; border-top: 1px dashed var(--line); }
.ext-card-actions .fr-chip.danger { color: var(--hanko); }
.ext-card-actions .fr-chip:disabled { opacity: .55; cursor: not-allowed; }
.ext-bind-form { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 10px; }
.ext-bind-form input { flex: 1; min-width: 0; height: 32px; padding: 0 8px; background: var(--paper); border: 1px solid var(--line); color: var(--ink); font: 12px var(--mono); }
.ext-bind-form .fr-button { min-height: 32px; padding: 4px 10px; font-size: 12px; }
.ext-card-error { margin-top: 8px; font-size: 13px; }
.ext-newer { margin-bottom: 10px; padding: 8px; background: var(--raised); border: 1px solid var(--gold); font-size: 13px; }
.ext-newer .fr-chip, .ext-stale { color: var(--gold); }
.ext-newer > div, .ext-cache, .ext-candidates li { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.ext-version-actions { margin-top: 6px; }
.ext-version-actions .fr-button { min-height: 32px; padding: 4px 8px; }
.ext-cache { padding-block: 8px; }
.ext-candidates { margin: 8px 0 0; padding: 0; list-style: none; }
.ext-candidates li { justify-content: space-between; padding-block: 6px; border-top: 1px solid var(--line); }
@container room (max-width: 720px) { .sources { grid-template-columns: 1fr; } }
</style>
