<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import type {
  NovelBook,
  NovelCacheAheadStatus,
  NovelPurifyRule,
  NovelSwapCandidate,
  NovelTocItem,
  TocCheck,
} from '../../api/novel'
import type { EpubReaderSettings } from '../../lib/epub'
import { buildTocSegments, findSegmentForChapter } from '../../lib/novel'
import {
  formatLooseTitleSuffix,
  formatSwapCheckSuffix,
  type SwapConfirmState,
} from '../../lib/novel-swap-check'
import EpubTypographyPane from '../reader/EpubTypographyPane.vue'

export type NovelDrawerTab = 'toc' | 'swap' | 'clean' | 'type'

type TocRenderEntry =
  | { type: 'vol'; key: string; title: string }
  | { type: 'chapter'; key: string; item: NovelTocItem }

const props = defineProps<{
  open: boolean
  tab: NovelDrawerTab
  book: NovelBook | null
  tocItems: NovelTocItem[]
  currentChapterIndex: number
  candidates: NovelSwapCandidate[]
  tocChecks: ReadonlyMap<string, TocCheck>
  checkingUrls: ReadonlySet<string>
  clickCheckingUrl: string
  pendingConfirm: SwapConfirmState | null
  loadingCandidates: boolean
  swappingSourceUrl: string
  singleSourceOverride: { sourceId: string; sourceName: string } | null
  loadingFromSource: boolean
  loadingFromSourceUrl?: string
  purifyRules: NovelPurifyRule[]
  purifyRemovedCount: number
  purifyLoading: boolean
  purifyError: string
  isAdmin: boolean
  settings: EpubReaderSettings
  fontFamilies: string[]
  cachingAhead: boolean
  cacheStatus: NovelCacheAheadStatus | null
}>()

const emit = defineEmits<{
  close: []
  tab: [NovelDrawerTab]
  jumpChapter: [index: number]
  cacheAhead: []
  swapSource: [candidate: NovelSwapCandidate]
  confirmSwap: []
  cancelConfirm: []
  fetchFromSource: [sourceUrl: string]
  clearSingleSource: []
  refreshCandidates: []
  togglePurifyRule: [rule: NovelPurifyRule]
  createPurifyRule: [payload: { name: string; pattern: string; replacement: string; isRegex: boolean }]
  deletePurifyRule: [ruleId: string]
  updateSetting: [patch: Partial<EpubReaderSettings>]
  swapListFocus: [focused: boolean]
}>()

function onSwapListFocusOut(event: FocusEvent) {
  const cur = event.currentTarget as HTMLElement | null
  const related = event.relatedTarget as Node | null
  if (!cur || !related || !cur.contains(related)) {
    emit('swapListFocus', false)
  }
}

const bodyRef = ref<HTMLElement | null>(null)
const activeSegment = ref(0)
const selectedFromSourceUrl = ref('')

const newRuleName = ref('')
const newRulePattern = ref('')
const newRuleReplacement = ref('')
const newRuleRegex = ref(true)

const segments = computed(() => buildTocSegments(props.tocItems, 'asc', 150))
const currentSegmentItems = computed(() => segments.value[activeSegment.value]?.items ?? [])

const renderedTocEntries = computed<TocRenderEntry[]>(() => {
  const entries: TocRenderEntry[] = []
  let lastVol: string | null = null
  for (const ch of currentSegmentItems.value) {
    if (ch.isVolume) {
      const volTitle = ch.title || ch.volumeName || ''
      if (volTitle) {
        entries.push({ type: 'vol', key: `vol-${ch.index}`, title: volTitle })
        lastVol = ch.volumeName ?? volTitle
      }
      continue
    }
    if (ch.volumeName && ch.volumeName !== lastVol) {
      entries.push({ type: 'vol', key: `vol-hdr-${ch.index}-${ch.volumeName}`, title: ch.volumeName })
      lastVol = ch.volumeName
    }
    entries.push({ type: 'chapter', key: `ch-${ch.index}`, item: ch })
  }
  return entries
})

const currentCandidate = computed(() => props.candidates.find(c => c.isCurrent) ?? null)
const otherCandidates = computed(() => props.candidates.filter(c => !c.isCurrent))
const usableOtherCandidates = computed(() =>
  otherCandidates.value.filter(c => !(c.needsLogin && !c.loggedIn) && Boolean(c.bookUrl)),
)

watch(
  usableOtherCandidates,
  list => {
    if (!list.some(c => c.sourceUrl === selectedFromSourceUrl.value)) {
      selectedFromSourceUrl.value = list[0]?.sourceUrl ?? ''
    }
  },
  { immediate: true },
)

async function syncTocScroll() {
  if (!props.open || props.tab !== 'toc') return
  activeSegment.value = findSegmentForChapter(segments.value, props.currentChapterIndex)
  await nextTick()
  const nowLink = bodyRef.value?.querySelector<HTMLElement>('.nr-toc a.now')
  nowLink?.scrollIntoView({ block: 'center' })
}

watch(
  [() => props.open, () => props.tab, () => props.currentChapterIndex, () => props.tocItems.length],
  () => {
    void syncTocScroll()
  },
)

function formatElapsed(ms?: number): string {
  if (ms === undefined || ms === null) return '—'
  return ms >= 1000 ? `${(ms / 1000).toFixed(1)} s` : `${ms} ms`
}

function candidateCheckSuffix(candidate: NovelSwapCandidate): string | null {
  if (candidate.needsLogin && !candidate.loggedIn) return null
  return formatSwapCheckSuffix(
    props.tocChecks.get(candidate.sourceUrl),
    props.checkingUrls.has(candidate.sourceUrl),
  )
}

function tierLabel(scopeType: NovelPurifyRule['scopeType']): string {
  if (scopeType === 'global') return '全局'
  if (scopeType === 'source') return '本书源'
  return '本书'
}

function submitNewRule() {
  if (!newRuleName.value.trim() || !newRulePattern.value) return
  emit('createPurifyRule', {
    name: newRuleName.value.trim(),
    pattern: newRulePattern.value,
    replacement: newRuleReplacement.value,
    isRegex: newRuleRegex.value,
  })
  newRuleName.value = ''
  newRulePattern.value = ''
  newRuleReplacement.value = ''
}

const cacheBtnLabel = computed(() => {
  if (!props.cachingAhead) return '缓存后面 50 章'
  if (props.cacheStatus && props.cacheStatus.total > 0) {
    return `缓存中 ${props.cacheStatus.completed}/${props.cacheStatus.total}…`
  }
  return '正在缓存…'
})
</script>

<template>
  <aside
    class="nr-chrome nr-drawer"
    :class="{ open }"
    :aria-hidden="!open"
    :inert="!open"
    aria-label="阅读器抽屉"
  >
    <nav class="nr-dtabs" role="tablist" aria-label="阅读器功能">
      <button type="button" role="tab" :aria-selected="tab === 'toc'" @click="emit('tab', 'toc')">目录</button>
      <button type="button" role="tab" :aria-selected="tab === 'swap'" @click="emit('tab', 'swap')">换源</button>
      <button type="button" role="tab" :aria-selected="tab === 'clean'" @click="emit('tab', 'clean')">净化</button>
      <button type="button" role="tab" :aria-selected="tab === 'type'" @click="emit('tab', 'type')">排版</button>
      <button type="button" class="nr-drawer-x" aria-label="关闭" @click="emit('close')">×</button>
    </nav>

    <div ref="bodyRef" class="nr-dbody">
      <div v-show="tab === 'toc'">
        <div v-if="segments.length > 1" class="nr-toc-segs">
          <button
            v-for="(seg, idx) in segments"
            :key="seg.label"
            type="button"
            class="novel-chip"
            :class="{ on: idx === activeSegment }"
            @click="activeSegment = idx"
          >
            {{ seg.label }}
          </button>
        </div>

        <p v-if="renderedTocEntries.length === 0" class="nr-dnote">暂无目录章节。</p>
        <div v-else class="nr-toc">
          <template v-for="entry in renderedTocEntries" :key="entry.key">
            <div v-if="entry.type === 'vol'" class="nr-toc-vol">{{ entry.title }}</div>
            <a
              v-else
              href="#"
              :class="{
                read: entry.item.index < currentChapterIndex || entry.item.readState === 'read',
                now: entry.item.index === currentChapterIndex,
              }"
              @click.prevent="emit('jumpChapter', entry.item.index)"
            >
              <span class="nr-toc-title">{{ entry.item.title }}</span>
              <span v-if="entry.item.isCached" class="c">缓</span>
              <span v-if="entry.item.index === currentChapterIndex" class="n">当前</span>
            </a>
          </template>
        </div>

        <div v-if="book?.kind === 'network'" class="nr-toc-foot">
          <button
            type="button"
            class="novel-btn sm ghost"
            :disabled="cachingAhead"
            @click="emit('cacheAhead')"
          >
            {{ cacheBtnLabel }}
          </button>
        </div>
        <p class="nr-dnote">绿色「缓」是已经缓存的章节。往后翻时会自动预取后面 5 章。</p>
      </div>

      <div v-show="tab === 'swap'">
        <div v-if="book?.kind === 'local_txt'" class="nr-dsec">
          <h3>本地 TXT</h3>
          <p class="nr-dnote">本地 TXT 书籍不支持网络换源。</p>
        </div>

        <template v-else>
          <div class="nr-dsec">
            <div class="nr-dsec-head">
              <h3>当前</h3>
              <button
                type="button"
                class="novel-btn sm ghost"
                :disabled="loadingCandidates"
                @click="emit('refreshCandidates')"
              >
                {{ loadingCandidates ? '测速中…' : '重新测速' }}
              </button>
            </div>
            <div class="nr-rule">
              <span>
                <b>{{ book?.sourceName || '未知书源' }}</b>
                <template v-if="currentCandidate?.elapsedMs !== undefined"> · {{ formatElapsed(currentCandidate.elapsedMs) }}</template>
              </span>
              <span class="novel-tag ok">在用</span>
            </div>
          </div>

          <div
            class="nr-dsec"
            @focusin="emit('swapListFocus', true)"
            @focusout="onSwapListFocusOut"
          >
            <h3>别的书源</h3>
            <p v-if="loadingCandidates && otherCandidates.length === 0" class="nr-dnote">正在测速搜索可用书源…</p>
            <p v-else-if="otherCandidates.length === 0" class="nr-dnote">暂未找到其他可用书源。</p>
            <div v-for="c in otherCandidates" :key="`${c.sourceId}-${c.sourceUrl}`" class="nr-rule nr-swap-row">
              <span>
                {{ c.sourceName }}
                <span
                  v-if="tocChecks.get(c.sourceUrl)?.verdict === 'warn'"
                  class="novel-tag warn"
                >注意</span>
                <span
                  v-else-if="tocChecks.get(c.sourceUrl)?.verdict === 'mismatch'"
                  class="novel-tag bad"
                >对不上</span>
                <small class="nr-submeta">
                  {{ formatElapsed(c.elapsedMs) }}
                  <template v-if="c.latestChapter"> · {{ c.latestChapter }}</template>
                  <template v-if="c.needsLogin && !c.loggedIn"> · 要登录</template>
                  <template v-else-if="c.authorMatched === false"> · 作者未核对</template>
                  <template v-if="candidateCheckSuffix(c)"> · {{ candidateCheckSuffix(c) }}</template>
                  <template v-if="formatLooseTitleSuffix(c)"> · {{ formatLooseTitleSuffix(c) }}</template>
                </small>
              </span>
              <button
                type="button"
                class="novel-btn sm ghost"
                :disabled="Boolean(swappingSourceUrl) || clickCheckingUrl === c.sourceUrl || (c.needsLogin && !c.loggedIn) || !c.bookUrl"
                @click="emit('swapSource', c)"
              >
                {{
                  swappingSourceUrl === c.sourceUrl
                    ? '切换中…'
                    : clickCheckingUrl === c.sourceUrl
                      ? '核对中…'
                      : '换'
                }}
              </button>
              <div v-if="pendingConfirm?.candidate.sourceUrl === c.sourceUrl" class="nr-swap-confirm">
                <span class="nr-swap-confirm-msg">{{ pendingConfirm.message }}</span>
                <span class="nr-swap-confirm-acts">
                  <button
                    type="button"
                    class="novel-btn sm"
                    :class="pendingConfirm.verdict === 'mismatch' ? 'danger' : 'primary'"
                    :disabled="Boolean(swappingSourceUrl)"
                    @click="emit('confirmSwap')"
                  >
                    仍然换
                  </button>
                  <button
                    type="button"
                    class="novel-btn sm ghost"
                    :disabled="Boolean(swappingSourceUrl)"
                    @click="emit('cancelConfirm')"
                  >
                    算了
                  </button>
                </span>
              </div>
            </div>
          </div>

          <div class="nr-dsec">
            <h3>只这一章</h3>
            <p class="nr-dnote" style="margin-top: 0; margin-bottom: 8px">
              这章内容不对？从别的源拉这一章，不换整本书的书源。
            </p>
            <div class="nr-from-source">
              <select v-model="selectedFromSourceUrl" aria-label="选择单章书源" :disabled="usableOtherCandidates.length === 0">
                <option v-if="usableOtherCandidates.length === 0" value="">暂无可用源</option>
                <option v-for="c in usableOtherCandidates" :key="c.sourceUrl" :value="c.sourceUrl">
                  {{ c.sourceName }} ({{ formatElapsed(c.elapsedMs) }})
                </option>
              </select>
              <button
                type="button"
                class="novel-btn sm ghost"
                :disabled="!selectedFromSourceUrl || (loadingFromSource && (!loadingFromSourceUrl || selectedFromSourceUrl === loadingFromSourceUrl))"
                @click="emit('fetchFromSource', selectedFromSourceUrl)"
              >
                {{ loadingFromSource && (!loadingFromSourceUrl || selectedFromSourceUrl === loadingFromSourceUrl) ? '拉取中…' : '试一下' }}
              </button>
            </div>
            <div v-if="singleSourceOverride" class="nr-override-bar">
              <span>当前单章临时来自「{{ singleSourceOverride.sourceName }}」</span>
              <button type="button" class="novel-btn sm ghost" @click="emit('clearSingleSource')">恢复原书源</button>
            </div>
          </div>
        </template>
      </div>

      <div v-show="tab === 'clean'">
        <div class="nr-dsec">
          <h3>这本书用到的净化规则</h3>
          <p v-if="purifyError" class="nr-dnote" role="alert">{{ purifyError }}</p>

          <div v-for="rule in purifyRules" :key="rule.id" class="nr-rule">
            <span>
              <span class="nr-tier-tag">{{ tierLabel(rule.scopeType) }}</span>
              {{ rule.name }}
              <button
                v-if="isAdmin && rule.scopeType === 'book'"
                type="button"
                class="nr-del-link"
                :disabled="purifyLoading"
                @click="emit('deletePurifyRule', rule.id)"
              >删除</button>
            </span>
            <button
              type="button"
              class="sw"
              :class="{ on: rule.enabled }"
              role="switch"
              :aria-checked="rule.enabled"
              :aria-label="rule.name"
              :disabled="!isAdmin || purifyLoading"
              @click="emit('togglePurifyRule', rule)"
            />
            <code>{{ rule.pattern }}</code>
          </div>

          <div class="nr-rule is-disabled">
            <span>
              繁体转简体
              <small class="nr-tier-tag">暂不支持</small>
            </span>
            <button
              type="button"
              class="sw"
              role="switch"
              aria-checked="false"
              aria-label="繁体转简体（暂不支持）"
              disabled
            />
          </div>
        </div>

        <form v-if="isAdmin" class="nr-dsec nr-rule-form" @submit.prevent="submitNewRule">
          <h3>新建本书规则</h3>
          <div class="fld">
            <label for="nr-rule-name">规则名称</label>
            <input id="nr-rule-name" v-model="newRuleName" type="text" placeholder="例如：去掉推广尾巴" required>
          </div>
          <div class="fld">
            <label for="nr-rule-pattern">匹配正则或文本</label>
            <input id="nr-rule-pattern" v-model="newRulePattern" type="text" placeholder="例如：请记住.*$" required>
          </div>
          <div class="fld">
            <label for="nr-rule-replacement">替换成</label>
            <input id="nr-rule-replacement" v-model="newRuleReplacement" type="text" placeholder="留空表示删掉">
          </div>
          <label class="nr-check">
            <input v-model="newRuleRegex" type="checkbox">
            <span>使用正则表达式</span>
          </label>
          <button type="submit" class="novel-btn sm primary" :disabled="purifyLoading || !newRuleName.trim() || !newRulePattern">
            添加本书规则
          </button>
        </form>

        <p class="nr-dnote">
          净化规则就是 Legado 的「替换规则」，支持全局、本书源、本书三层；这一章去掉了 {{ purifyRemovedCount }} 处。
        </p>
      </div>

      <div v-show="tab === 'type'">
        <EpubTypographyPane
          :settings="settings"
          :font-families="fontFamilies"
          :vertical-active="false"
          :cjk-book="false"
          :show-epub-extras="false"
          @update-setting="emit('updateSetting', $event)"
        />
      </div>
    </div>
  </aside>
</template>
