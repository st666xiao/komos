<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import {
  bindExternal,
  describeExtError,
  getIdleMatchStatus,
  listUnmatched,
  pauseIdleMatch,
  resumeIdleMatch,
  runIdleMatchNow,
  unbindExternal,
  type ExternalSource,
  type IdleMatchStatus,
  type UnmatchedCandidate,
  type UnmatchedItem,
} from '../api/ext'
import { t } from '../i18n'
import { bookRoute, seriesRoute } from '../lib/catalog'
import {
  candidateBindRef,
  candidateCover,
  countUnmatched,
  filterUnmatched,
  formatCandidateEvidence,
  formatIdleStatus,
  formatUnmatchedReason,
  formatUnmatchedTime,
  isScraperOfflineError,
} from '../lib/g7c'
import '../styles/ext-match.css'

const controller = new AbortController()
const { signal } = controller

const loading = ref(true)
const offline = ref(false)
const pageError = ref('')
const idleStatus = ref<IdleMatchStatus>({})
const rawItems = ref<UnmatchedItem[]>([])
const activeSource = ref<'all' | ExternalSource>('all')
const onlyNeedsReview = ref(false)
const skippedItems = ref(new Map<string, number>())
let skipOrder = 0

const idleBusy = ref(false)
const idleMessage = ref('')
const manualInputs = ref<Record<string, string>>({})
const busyItems = ref<Record<string, boolean>>({})
const itemErrors = ref<Record<string, string>>({})
const boundItems = ref<Record<string, { label: string }>>({})
const undoTimers = new Map<string, ReturnType<typeof setTimeout>>()

let refreshTimer: ReturnType<typeof setInterval> | undefined

function entryKey(item: Pick<UnmatchedItem, 'source' | 'target_id'>) {
  return `${item.source}:${item.target_id}`
}

function itemDisplayTitle(item: UnmatchedItem) {
  return item.display_title?.trim() || item.title
}

function itemRoute(item: UnmatchedItem) {
  return item.target_kind === 'series' ? seriesRoute(item.target_id) : bookRoute(item.target_id)
}

function sourceBadge(source: ExternalSource) {
  if (source === 'ehentai') return 'E-HENTAI'
  if (source === 'dlsite') return 'DLSITE'
  return 'BANGUMI'
}

function manualPlaceholder(source: ExternalSource) {
  if (source === 'ehentai') return t('extBindPlaceholderEhentai')
  if (source === 'dlsite') return t('extBindPlaceholderDlsite')
  return t('extBindPlaceholderBangumi')
}

const formattedIdle = computed(() => formatIdleStatus(idleStatus.value))

const activeUnboundItems = computed(() =>
  rawItems.value.filter(item => !boundItems.value[entryKey(item)]),
)

const counts = computed(() => countUnmatched(activeUnboundItems.value))

const visibleItems = computed(() => {
  const ordered = [...rawItems.value].sort((a, b) =>
    (skippedItems.value.get(entryKey(a)) ?? 0) - (skippedItems.value.get(entryKey(b)) ?? 0)
    || Number(b.at ?? 0) - Number(a.at ?? 0),
  )
  return ordered.filter(item => {
    const isBound = Boolean(boundItems.value[entryKey(item)])
    if (activeSource.value !== 'all' && item.source !== activeSource.value) return false
    if (onlyNeedsReview.value && !isBound && item.reason !== 'needs_review') return false
    return true
  })
})

function focusAdjacentReview(row: HTMLElement, offset: number) {
  const links = Array.from(row.parentElement?.querySelectorAll<HTMLAnchorElement>('.em-rq-title a') ?? [])
  const index = links.findIndex(link => row.contains(link))
  const target = index >= 0 ? links[index + offset] : undefined
  target?.focus()
}

function navigateReview(event: KeyboardEvent) {
  if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  if (event.target instanceof HTMLElement && event.target.closest('input, textarea, select, [contenteditable]')) return
  if (!(event.currentTarget instanceof HTMLElement)) return
  event.preventDefault()
  focusAdjacentReview(event.currentTarget, event.key === 'ArrowUp' ? -1 : 1)
}

function skipForRound(item: UnmatchedItem, event: MouseEvent) {
  if (event.currentTarget instanceof HTMLElement) {
    const row = event.currentTarget.closest<HTMLElement>('.em-rq')
    if (row) focusAdjacentReview(row, 1)
  }
  skippedItems.value.set(entryKey(item), ++skipOrder)
}

async function refreshStatusOnly() {
  try {
    const next = await getIdleMatchStatus(signal)
    if (signal.aborted) return
    idleStatus.value = next
    offline.value = false
  } catch (cause) {
    if (signal.aborted) return
    if (isScraperOfflineError(cause)) offline.value = true
  }
}

async function loadAll() {
  loading.value = true
  pageError.value = ''
  try {
    const [statusData, listData] = await Promise.all([
      getIdleMatchStatus(signal),
      listUnmatched('all', 500, signal),
    ])
    if (signal.aborted) return
    idleStatus.value = statusData
    rawItems.value = filterUnmatched(listData, 'all', false)
    offline.value = false
  } catch (cause) {
    if (signal.aborted) return
    if (isScraperOfflineError(cause)) {
      offline.value = true
    } else {
      pageError.value = describeExtError(cause)
    }
  } finally {
    if (!signal.aborted) loading.value = false
  }
}

async function handlePauseOrResume() {
  if (idleBusy.value) return
  idleBusy.value = true
  pageError.value = ''
  idleMessage.value = ''
  try {
    idleStatus.value = formattedIdle.value.paused
      ? await resumeIdleMatch()
      : await pauseIdleMatch(24)
  } catch (cause) {
    if (isScraperOfflineError(cause)) offline.value = true
    else pageError.value = describeExtError(cause)
  } finally {
    idleBusy.value = false
  }
}

async function handleRunNow() {
  if (idleBusy.value) return
  idleBusy.value = true
  pageError.value = ''
  idleMessage.value = ''
  try {
    await runIdleMatchNow()
    idleStatus.value = await getIdleMatchStatus(signal)
    idleMessage.value = t('extMatchRunNowDone')
  } catch (cause) {
    if (signal.aborted) return
    if (isScraperOfflineError(cause)) offline.value = true
    else pageError.value = describeExtError(cause)
  } finally {
    idleBusy.value = false
  }
}

function clearUndoTimer(key: string) {
  const existing = undoTimers.get(key)
  if (existing !== undefined) {
    clearTimeout(existing)
    undoTimers.delete(key)
  }
}

async function bindItem(item: UnmatchedItem, refValue: string) {
  const key = entryKey(item)
  const trimmed = refValue.trim()
  if (!trimmed || busyItems.value[key]) return
  busyItems.value[key] = true
  itemErrors.value[key] = ''
  try {
    await bindExternal(item.source, item.target_id, trimmed)
    if (signal.aborted) return
    boundItems.value[key] = { label: itemDisplayTitle(item) }
    manualInputs.value[key] = ''
    clearUndoTimer(key)
    const timer = setTimeout(() => {
      undoTimers.delete(key)
      delete boundItems.value[key]
      rawItems.value = rawItems.value.filter(entry => entryKey(entry) !== key)
    }, 5_000)
    undoTimers.set(key, timer)
  } catch (cause) {
    if (signal.aborted) return
    if (isScraperOfflineError(cause)) offline.value = true
    else itemErrors.value[key] = describeExtError(cause)
  } finally {
    delete busyItems.value[key]
  }
}

function bindCandidate(item: UnmatchedItem, cand: UnmatchedCandidate) {
  const refValue = candidateBindRef(item.source, cand)
  if (!refValue) return
  void bindItem(item, refValue)
}

async function undoBind(item: UnmatchedItem) {
  const key = entryKey(item)
  if (busyItems.value[key]) return
  clearUndoTimer(key)
  busyItems.value[key] = true
  itemErrors.value[key] = ''
  try {
    await unbindExternal(item.source, item.target_id)
    if (signal.aborted) return
    delete boundItems.value[key]
  } catch (cause) {
    if (signal.aborted) return
    if (isScraperOfflineError(cause)) offline.value = true
    else itemErrors.value[key] = describeExtError(cause)
  } finally {
    delete busyItems.value[key]
  }
}

onUnmounted(() => {
  controller.abort()
  if (refreshTimer !== undefined) clearInterval(refreshTimer)
  for (const timer of undoTimers.values()) clearTimeout(timer)
  undoTimers.clear()
})

void loadAll().then(() => {
  if (!signal.aborted) {
    refreshTimer = setInterval(() => {
      void refreshStatusOnly()
    }, 60_000)
  }
})
</script>

<template>
  <section class="em-page">
    <nav class="em-crumb">
      <RouterLink to="/admin">{{ t('admin') }}</RouterLink>
      <span aria-hidden="true">/</span>
      <span>{{ t('extMatchPageTitle') }}</span>
    </nav>

    <header class="em-head">
      <h1>{{ t('extMatchPageTitle') }}</h1>
      <span class="meta">{{ t('extMatchPageNote') }}</span>
    </header>

    <section v-if="offline" class="em-offline" role="status">
      <h2>{{ t('extMatchOfflineTitle') }}</h2>
      <p>{{ t('extMatchOfflineDesc') }}</p>
      <button type="button" class="em-btn primary" :disabled="loading" @click="loadAll">
        {{ t('extMatchRetry') }}
      </button>
    </section>

    <template v-else>
      <div class="em-idle" :class="{ paused: formattedIdle.paused, banned: formattedIdle.isBanned }">
        <span class="em-dot" aria-hidden="true" />
        <span class="em-idle-text">
          后台配对：今日已处理 <b class="mono">{{ formattedIdle.processedToday.toLocaleString('en-US') }}</b> 本，还剩
          <b class="mono">{{ formattedIdle.remaining.toLocaleString('en-US') }}</b> 本 · {{ formattedIdle.windowText }} 运行
          <template v-if="formattedIdle.paused">
            · 已暂停（{{ formattedIdle.pauseReasonText }}<template v-if="formattedIdle.resumeAtText">，预计 {{ formattedIdle.resumeAtText }} 恢复</template>）
          </template>
        </span>
        <span class="sp">
          <button type="button" class="em-btn" :disabled="idleBusy || loading" @click="handlePauseOrResume">
            {{ formattedIdle.paused ? t('extMatchResume') : t('extMatchPause24h') }}
          </button>
          <button type="button" class="em-btn" :disabled="idleBusy || loading" @click="handleRunNow">
            {{ t('extMatchRunNow') }}
          </button>
        </span>
      </div>

      <p v-if="idleMessage" class="em-status-msg" role="status">{{ idleMessage }}</p>
      <p v-if="pageError" class="em-error" role="alert">{{ pageError }}</p>

      <div class="em-tabs" role="tablist" :aria-label="t('extMatchPageTitle')">
        <button type="button" :aria-pressed="activeSource === 'all'" @click="activeSource = 'all'">
          {{ t('extMatchTabAll') }}<b>{{ counts.all }}</b>
        </button>
        <button type="button" :aria-pressed="activeSource === 'ehentai'" @click="activeSource = 'ehentai'">
          {{ t('extMatchTabEhentai') }}<b>{{ counts.ehentai }}</b>
        </button>
        <button type="button" :aria-pressed="activeSource === 'dlsite'" @click="activeSource = 'dlsite'">
          {{ t('extMatchTabDlsite') }}<b>{{ counts.dlsite }}</b>
        </button>
        <button type="button" :aria-pressed="activeSource === 'bangumi'" @click="activeSource = 'bangumi'">
          {{ t('extMatchTabBangumi') }}<b>{{ counts.bangumi }}</b>
        </button>
        <button
          type="button"
          class="em-review-toggle"
          :aria-pressed="onlyNeedsReview"
          @click="onlyNeedsReview = !onlyNeedsReview"
        >
          {{ t('extMatchOnlyNeedsReview') }}<b>{{ counts.needsReview }}</b>
        </button>
      </div>

      <p v-if="loading" class="meta" role="status" style="margin-top: 16px">{{ t('loading') }}</p>
      <p v-else-if="!visibleItems.length" class="em-empty">{{ t('extMatchEmpty') }}</p>

      <div v-else>
        <template v-for="item in visibleItems" :key="entryKey(item)">
          <div v-if="boundItems[entryKey(item)]" class="em-bound" role="status">
            <span>{{ t('extMatchBoundUndoPrefix') }} · <b>{{ boundItems[entryKey(item)].label }}</b></span>
            <button
              type="button"
              class="em-bound-undo"
              :disabled="Boolean(busyItems[entryKey(item)])"
              @click="undoBind(item)"
            >
              {{ t('extMatchUndo') }}
            </button>
          </div>

          <article v-else class="em-rq" @keydown="navigateReview">
            <RouterLink class="em-cov" :to="itemRoute(item)">
              <img :src="item.cover_url" :alt="itemDisplayTitle(item)" loading="lazy">
            </RouterLink>
            <div class="em-rq-body">
              <h2 class="em-rq-title"><RouterLink :to="itemRoute(item)">{{ itemDisplayTitle(item) }}</RouterLink></h2>
              <div class="em-why">
                <span class="em-src">{{ sourceBadge(item.source) }}</span>
                <span class="em-reason" :class="{ low: formatUnmatchedReason(item.reason, item.score, item.candidates?.length ?? 0).low }">
                  {{ formatUnmatchedReason(item.reason, item.score, item.candidates?.length ?? 0).text }}
                </span>
                <span v-if="formatUnmatchedTime(item.at, item.trigger)" class="meta">
                  {{ formatUnmatchedTime(item.at, item.trigger) }}
                </span>
              </div>

              <div v-if="item.candidates?.length" class="em-cands">
                <div v-for="(cand, idx) in item.candidates" :key="idx" class="em-cand">
                  <span class="em-cov">
                    <img v-if="candidateCover(cand)" :src="candidateCover(cand)" :alt="cand.title_cn || cand.title || ''" loading="lazy">
                  </span>
                  <div class="em-cand-info">
                    <div class="t">{{ cand.title_cn || cand.title || candidateBindRef(item.source, cand) }}</div>
                    <div v-if="cand.score != null" class="sc">{{ cand.score.toFixed(2) }}</div>
                    <div v-if="formatCandidateEvidence(cand.evidence).length" class="em-ev">
                      <span
                        v-for="(ev, eIdx) in formatCandidateEvidence(cand.evidence)"
                        :key="eIdx"
                        :class="{ bad: ev.bad }"
                      >{{ ev.label }}</span>
                    </div>
                  </div>
                  <button
                    type="button"
                    :disabled="Boolean(busyItems[entryKey(item)]) || !candidateBindRef(item.source, cand)"
                    @click="bindCandidate(item, cand)"
                  >
                    {{ busyItems[entryKey(item)] ? t('extActionWorking') : t('extMatchBindThis') }}
                  </button>
                </div>
              </div>

              <form class="em-manual" @submit.prevent="bindItem(item, manualInputs[entryKey(item)] ?? '')">
                <input
                  v-model="manualInputs[entryKey(item)]"
                  type="text"
                  :placeholder="manualPlaceholder(item.source)"
                  :aria-label="manualPlaceholder(item.source)"
                  :disabled="Boolean(busyItems[entryKey(item)])"
                >
                <button
                  type="submit"
                  class="em-btn"
                  :disabled="Boolean(busyItems[entryKey(item)]) || !(manualInputs[entryKey(item)] ?? '').trim()"
                >
                  {{ t('extMatchBindByLink') }}
                </button>
                <button type="button" class="em-btn" :disabled="Boolean(busyItems[entryKey(item)])"
                  @click="skipForRound(item, $event)">{{ t('extMatchSkipForRound') }}</button>
              </form>

              <p v-if="itemErrors[entryKey(item)]" class="em-error" role="alert">{{ itemErrors[entryKey(item)] }}</p>
            </div>
          </article>
        </template>
      </div>
    </template>
  </section>
</template>
