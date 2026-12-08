<script setup lang="ts">
import { computed, ref } from 'vue'
import { RouterLink } from 'vue-router'
import {
  bindExternal,
  describeExtError,
  externalLink,
  matchExternal,
  refreshExternal,
  unbindExternal,
  type ExternalEntry,
} from '../../api/ext'
import { t } from '../../i18n'
import { compactCount, formatBgmCacheStatus, formatBgmEvidence, groupBgmAuthors } from '../../lib/g7a'

const props = defineProps<{
  entry: ExternalEntry
  booksCount: number
  seriesId?: string
  admin?: boolean
}>()

const emit = defineEmits<{
  updated: [entry: ExternalEntry]
}>()

const aliasesExpanded = ref(false)
const tagsExpanded = ref(false)
const summaryExpanded = ref(false)
const busyAction = ref<'' | 'match' | 'bind' | 'refresh' | 'unbind'>('')
const bindOpen = ref(false)
const bindInput = ref('')
const confirmUnbind = ref(false)
const actionError = ref('')

const canManage = computed(() => Boolean(props.admin && props.seriesId))
const displayTitle = computed(() => props.entry.display_title?.zh || props.entry.title_cn || props.entry.title || 'Bangumi')
const hasScore = computed(() => props.entry.rating != null || props.entry.rating_count != null || props.entry.rank != null)
const cacheStatus = computed(() => formatBgmCacheStatus(props.entry.fetched_at, props.entry.stale))
const extUrl = computed(() => externalLink(props.entry.url))

const aliases = computed(() => (props.entry.aliases ?? []).map(a => a.trim()).filter(Boolean))
const visibleAliases = computed(() => aliasesExpanded.value ? aliases.value : aliases.value.slice(0, 1))
const hiddenAliasCount = computed(() => Math.max(0, aliases.value.length - 1))

const authors = computed(() => groupBgmAuthors(props.entry.authors))

const allTags = computed(() =>
  (props.entry.tags ?? [])
    .map(item => ({
      name: (item.value_zh || item.display || item.name || item.value || '').trim(),
      count: typeof item.count === 'number' ? item.count : undefined,
    }))
    .filter(item => item.name),
)
const visibleTags = computed(() => tagsExpanded.value ? allTags.value : allTags.value.slice(0, 6))
const hiddenTagCount = computed(() => Math.max(0, allTags.value.length - 6))

const summary = computed(() => props.entry.summary?.trim() || '')
const longSummary = computed(() => summary.value.length > 90)
const summaryText = computed(() =>
  summaryExpanded.value || !longSummary.value ? summary.value : summary.value.slice(0, 90) + '……',
)

const typeText = computed(() => {
  const parts: string[] = []
  if (props.entry.platform) parts.push(props.entry.platform)
  if (props.entry.is_series) parts.push(t('bgmTypeSeries'))
  return parts.join(' · ')
})

const evidenceItems = computed(() => formatBgmEvidence(props.entry.evidence))
const hasMatchFooter = computed(() => Boolean(props.entry.bind_method || props.entry.score != null || evidenceItems.value.length))

async function runAction(kind: 'match' | 'bind' | 'refresh' | 'unbind', task: () => Promise<ExternalEntry>) {
  if (busyAction.value || !props.seriesId) return
  busyAction.value = kind
  actionError.value = ''
  try {
    const next = await task()
    if (next && typeof next.matched === 'boolean') {
      emit('updated', next)
    }
    if (kind === 'bind') {
      bindOpen.value = false
      bindInput.value = ''
    }
    if (kind === 'unbind') {
      confirmUnbind.value = false
    }
  } catch (cause) {
    actionError.value = describeExtError(cause)
  } finally {
    busyAction.value = ''
  }
}

function handleMatch() {
  if (!props.seriesId) return
  confirmUnbind.value = false
  void runAction('match', () => matchExternal('bangumi', props.seriesId!))
}

function handleRefresh() {
  if (!props.seriesId) return
  confirmUnbind.value = false
  void runAction('refresh', () => refreshExternal('bangumi', props.seriesId!))
}

function handleBind() {
  if (!props.seriesId || !bindInput.value.trim()) return
  void runAction('bind', () => bindExternal('bangumi', props.seriesId!, bindInput.value.trim()))
}

function handleUnbind() {
  if (!props.seriesId) return
  void runAction('unbind', () => unbindExternal('bangumi', props.seriesId!))
}
</script>

<template>
  <section class="bgm-card">
    <header class="bgm-head">
      <span class="bgm-stamp" aria-hidden="true">番</span>
      <h3>{{ t('bgmPanelTitle') }}</h3>
      <span v-if="cacheStatus" class="bgm-cache" :class="{ stale: cacheStatus.stale }">
        <i aria-hidden="true" />{{ cacheStatus.text }}
      </span>
      <div class="bgm-tools">
        <a v-if="extUrl" class="fr-button bgm-open" :href="extUrl" target="_blank" rel="noopener noreferrer">
          {{ t('bgmOpenExternal') }}
        </a>
        <RouterLink v-if="canManage" class="bgm-match-link" to="/admin/match">
          {{ t('extIdleMatchLink') }}
        </RouterLink>
      </div>
    </header>

    <template v-if="entry.matched">
      <div class="bgm-body" :class="{ 'no-score': !hasScore }">
        <div v-if="hasScore" class="bgm-score">
          <b v-if="entry.rating != null">{{ entry.rating.toFixed(1) }}</b>
          <span v-if="entry.rating_count != null" class="meta">
            {{ t('bgmRatingCount', { count: entry.rating_count.toLocaleString('en-US') }) }}
          </span>
          <div v-if="entry.rank != null" class="bgm-rank">{{ t('bgmRank', { rank: entry.rank }) }}</div>
        </div>

        <div class="bgm-main">
          <dl class="bgm-kv">
            <template v-if="displayTitle">
              <dt>{{ t('bgmChineseTitle') }}</dt>
              <dd>{{ displayTitle }}</dd>
            </template>
            <template v-if="entry.title && entry.title !== displayTitle">
              <dt>{{ t('bgmOriginalTitle') }}</dt>
              <dd>{{ entry.title }}</dd>
            </template>
            <template v-if="aliases.length">
              <dt>{{ t('bgmAliases') }}</dt>
              <dd>
                {{ visibleAliases.join(' / ') }}
                <button
                  v-if="hiddenAliasCount > 0"
                  type="button"
                  class="bgm-inline-btn"
                  @click="aliasesExpanded = !aliasesExpanded"
                >
                  {{ aliasesExpanded ? t('bgmCollapse') : `+${hiddenAliasCount}` }}
                </button>
              </dd>
            </template>
            <template v-if="authors.length">
              <dt>{{ t('bgmAuthors') }}</dt>
              <dd>
                <span v-for="(author, idx) in authors" :key="author.name + idx" class="bgm-author">
                  {{ author.name }}<small v-if="author.roles.length">{{ author.roles.join(' · ') }}</small>
                  <template v-if="idx < authors.length - 1">、</template>
                </span>
              </dd>
            </template>
            <template v-if="entry.publisher">
              <dt>{{ t('bgmPublisher') }}</dt>
              <dd>{{ entry.publisher }}</dd>
            </template>
            <template v-if="entry.magazine">
              <dt>{{ t('bgmMagazine') }}</dt>
              <dd>{{ entry.magazine }}</dd>
            </template>
            <template v-if="entry.date">
              <dt>{{ t('bgmStartDate') }}</dt>
              <dd>{{ entry.date }}</dd>
            </template>
            <template v-if="entry.volumes != null">
              <dt>{{ t('bgmVolumes') }}</dt>
              <dd>
                {{ t('bgmVolumesCount', { count: entry.volumes }) }}
                <small>{{ t('bgmLibraryCount', { local: booksCount, total: entry.volumes }) }}</small>
              </dd>
            </template>
            <template v-else-if="booksCount > 0">
              <dt>{{ t('bgmVolumes') }}</dt>
              <dd>{{ t('bgmLibraryOnlyCount', { local: booksCount }) }}</dd>
            </template>
            <template v-if="typeText">
              <dt>{{ t('bgmType') }}</dt>
              <dd>{{ typeText }}</dd>
            </template>
          </dl>

          <div v-if="allTags.length" class="bgm-tags">
            <span v-for="tag in visibleTags" :key="tag.name" class="bgm-tag">
              <span>{{ tag.name }}</span><b v-if="tag.count != null">{{ compactCount(tag.count) }}</b>
            </span>
            <button
              v-if="hiddenTagCount > 0"
              type="button"
              class="bgm-tag bgm-tag-more"
              @click="tagsExpanded = !tagsExpanded"
            >
              {{ tagsExpanded ? t('bgmCollapse') : `+${hiddenTagCount}` }}
            </button>
          </div>

          <p v-if="summary" class="bgm-summary">
            {{ t('bgmSummaryPrefix') }}{{ summaryText }}
            <button
              v-if="longSummary"
              type="button"
              class="bgm-inline-btn"
              @click="summaryExpanded = !summaryExpanded"
            >
              （{{ t(summaryExpanded ? 'bgmCollapse' : 'bgmExpand') }}）
            </button>
          </p>
        </div>
      </div>
    </template>
    <p v-else class="meta bgm-empty">{{ t('extUnmatchedLabel') }}</p>

    <div v-if="(entry.matched && hasMatchFooter) || canManage" class="bgm-match">
      <template v-if="entry.matched && hasMatchFooter">
        {{ t('bgmMatchPrefix') }}
        <b>
          {{ entry.bind_method === 'auto' ? t('bgmMatchAuto') : entry.bind_method === 'manual' ? t('bgmMatchManual') : (entry.bind_method || '') }}
          <template v-if="entry.score != null"> {{ entry.score.toFixed(2) }}</template>
        </b>
        <template v-if="evidenceItems.length">
          · {{ t('bgmMatchEvidence') }} {{ evidenceItems.join(' / ') }}
        </template>
      </template>
      <template v-if="canManage">
        <span v-if="entry.matched && hasMatchFooter" aria-hidden="true">·</span>
        <span class="bgm-admin-label">{{ t('extAdminPrefix') }}</span>
        <button type="button" class="fr-chip" :disabled="Boolean(busyAction)" @click="handleMatch">
          {{ busyAction === 'match' ? t('extActionWorking') : t('extActionRematch') }}
        </button>
        <button type="button" class="fr-chip" :disabled="Boolean(busyAction)" :aria-expanded="bindOpen" @click="bindOpen = !bindOpen; confirmUnbind = false">
          {{ t('extActionRebind') }}
        </button>
        <button v-if="entry.matched" type="button" class="fr-chip" :disabled="Boolean(busyAction)" @click="handleRefresh">
          {{ busyAction === 'refresh' ? t('extActionWorking') : t('extActionRefresh') }}
        </button>
        <template v-if="entry.matched">
          <button v-if="!confirmUnbind" type="button" class="fr-chip danger" :disabled="Boolean(busyAction)" @click="confirmUnbind = true; bindOpen = false">
            {{ t('extActionUnbind') }}
          </button>
          <template v-else>
            <button type="button" class="fr-chip danger" :disabled="Boolean(busyAction)" @click="handleUnbind">
              {{ busyAction === 'unbind' ? t('extActionWorking') : t('extActionConfirmUnbind') }}
            </button>
            <button type="button" class="fr-chip" :disabled="Boolean(busyAction)" @click="confirmUnbind = false">
              {{ t('extActionCancel') }}
            </button>
          </template>
        </template>
      </template>
    </div>

    <form v-if="canManage && bindOpen" class="bgm-bind-form" @submit.prevent="handleBind">
      <input
        v-model="bindInput"
        type="text"
        :placeholder="t('extBindPlaceholderBangumi')"
        :aria-label="t('extBindPlaceholderBangumi')"
        :disabled="Boolean(busyAction)"
      >
      <button type="submit" class="fr-button primary bgm-bind-submit" :disabled="Boolean(busyAction) || !bindInput.trim()">
        {{ busyAction === 'bind' ? t('extActionWorking') : t('extActionBind') }}
      </button>
      <button type="button" class="fr-button" :disabled="Boolean(busyAction)" @click="bindOpen = false">
        {{ t('extActionCancel') }}
      </button>
    </form>

    <p v-if="actionError" class="bgm-error" role="alert">{{ actionError }}</p>
  </section>
</template>

<style scoped>
.bgm-card { border: 2px solid var(--ink); background: var(--raised); box-shadow: var(--shadow-sm); }
.bgm-head { display: flex; align-items: center; gap: 12px; padding: 12px 16px; border-bottom: 1px solid var(--line); flex-wrap: wrap; }
.bgm-stamp { display: inline-grid; place-items: center; width: 26px; height: 26px; background: var(--hanko); color: var(--on-hanko); font: 14px var(--serif); transform: rotate(-6deg); flex: none; }
.bgm-head h3 { font: 16px var(--serif); letter-spacing: .1em; margin: 0; }
.bgm-cache { font: 11px var(--mono); color: var(--dim); display: inline-flex; gap: 6px; align-items: center; }
.bgm-cache i { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); display: inline-block; }
.bgm-cache.stale i { background: var(--gold); }
.bgm-tools { margin-inline-start: auto; display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
.bgm-open { min-height: 32px; padding: 4px 12px; font-size: 12px; }
.bgm-match-link { font: 12px var(--mono); color: var(--dim); text-decoration: underline; text-underline-offset: 3px; }
.bgm-match-link:hover { color: var(--hanko); }
.bgm-body { display: grid; grid-template-columns: 200px minmax(0, 1fr); gap: 24px; padding: 18px 16px; }
.bgm-body.no-score { grid-template-columns: minmax(0, 1fr); }
.bgm-score { border: 1px solid var(--line); padding: 12px; text-align: center; align-self: start; background: var(--paper); }
.bgm-score b { display: block; font: 40px/1 var(--serif); color: var(--hanko); }
.bgm-score .meta { display: block; margin-top: 6px; }
.bgm-rank { margin-top: 10px; font: 13px var(--mono); border-top: 1px solid var(--line); padding-top: 8px; }
.bgm-main { min-width: 0; }
.bgm-kv { display: grid; grid-template-columns: 96px minmax(0, 1fr); gap: 7px 14px; font-size: 13px; margin: 0; }
.bgm-kv dt { color: var(--dim); font-size: 12px; }
.bgm-kv dd { margin: 0; overflow-wrap: anywhere; }
.bgm-kv dd small { color: var(--faint); font: 11px var(--mono); margin-left: 6px; }
.bgm-inline-btn { color: var(--hanko); font: 11px var(--mono); margin-left: 6px; text-decoration: underline; text-underline-offset: 2px; }
.bgm-tags { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 14px; }
.bgm-tag { display: inline-flex; align-items: center; gap: 6px; height: 28px; padding: 0 10px; border: 1px solid var(--line); font-size: 12px; color: var(--dim); background: var(--paper); }
.bgm-tag b { font: 11px var(--mono); color: var(--faint); font-weight: 400; }
.bgm-tag-more { cursor: pointer; color: var(--text); border-radius: var(--btn-radius); }
.bgm-tag-more:hover { border-color: var(--hanko); color: var(--hanko); }
.bgm-summary { margin-top: 12px; font-size: 13px; line-height: 1.8; color: var(--dim); white-space: pre-line; overflow-wrap: anywhere; }
.bgm-match { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; padding: 10px 16px; border-top: 1px dashed var(--line); font-size: 12px; color: var(--dim); }
.bgm-match b { font-family: var(--mono); color: var(--text); font-weight: 500; }
.bgm-admin-label { color: var(--dim); }
.bgm-match .fr-chip.danger { color: var(--hanko); }
.bgm-match .fr-chip:disabled { opacity: .55; cursor: not-allowed; }
.bgm-bind-form { display: flex; flex-wrap: wrap; gap: 8px; padding: 10px 16px 14px; border-top: 1px dashed var(--line); background: var(--paper); }
.bgm-bind-form input { flex: 1; min-width: 0; height: 34px; padding: 0 10px; background: var(--raised); border: 1px solid var(--line); color: var(--ink); font: 12px var(--mono); }
.bgm-bind-submit { min-height: 34px; padding: 4px 12px; font-size: 12px; }
.bgm-bind-form .fr-button { min-height: 34px; padding: 4px 12px; font-size: 12px; }
.bgm-error { margin: 0; padding: 8px 16px 12px; color: var(--error-text); font-size: 13px; overflow-wrap: anywhere; }
.bgm-empty { padding: 16px; margin: 0; }

@container room (max-width: 900px) {
  .bgm-body { grid-template-columns: 1fr; }
  .bgm-score { display: grid; grid-template-columns: auto 1fr; gap: 4px 16px; text-align: left; align-items: center; }
  .bgm-score b { grid-row: span 2; }
  .bgm-rank { border: 0; padding: 0; margin: 0; }
}
@container room (max-width: 640px) {
  .bgm-kv { grid-template-columns: 80px minmax(0, 1fr); }
  .bgm-tools { margin-inline-start: 0; width: 100%; }
}
</style>
