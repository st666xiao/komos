<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { RouterLink, useRouter } from 'vue-router'
import { bookThumbnail, fullPage, getBook, type Book } from '../../api/books'
import { editMetadata } from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import type { BlockedTag, DoujinBookDetailData } from '../../api/doujin'
import type { DisplayTitle } from '../../api/ext'
import { readPreferences, updatePreferences } from '../../api/personal'
import { canDownload, canStream } from '../../api/users'
import { t } from '../../i18n'
import {
  authorRoute,
  bookRoute,
  circleRoute,
  doujinBrowseDetailRoute,
  libraryRoute,
  readable,
  readerRoute,
  readPage,
} from '../../lib/catalog'
import {
  DOUJIN_PREF_KEYS,
  filenameTags,
  newTags,
  parseBlockedTagsPref,
  parsePreferredTranslatorsPref,
  parseTankoubonToc,
} from '../../lib/doujin'
import { cleanTitle } from '../../lib/title'
import { currentUser } from '../../router'
import CoverImage from '../catalog/CoverImage.vue'
import CatalogManagement from '../find-read/CatalogManagement.vue'
import ExternalDetails from '../find-read/ExternalDetails.vue'
import ReadingOptions from '../find-read/ReadingOptions.vue'

const props = defineProps<{
  book: Book
  doujin: DoujinBookDetailData
  libraryName: string
  hasCustomCover: boolean
  coverRevision: string
  admin: boolean
  localizedTitle?: DisplayTitle
  readingContext?: unknown
}>()

const emit = defineEmits<{
  'cover-changed': [revision: string]
  changed: []
}>()

const router = useRouter()
const controller = new AbortController()
onBeforeUnmount(() => controller.abort())

const blockedTags = ref<BlockedTag[]>([])
const preferredTranslators = ref<string[]>([])
const tagActionStatus = ref('')
const tagBusy = ref(false)
const filenameTagDialog = ref<HTMLDialogElement>()
const filenameTagPreview = ref<string[]>([])
const filenameTagBusy = ref(false)
const filenameTagError = ref('')
let longPressTimer: number | undefined

const isTankoubon = computed(() => props.doujin.isTankoubon)
const displayTitle = computed(() => props.localizedTitle?.zh.trim() || cleanTitle(props.doujin.title) || props.doujin.title)
const canRead = computed(() => readable(props.book) && canStream(currentUser.value))
const targetPage = computed(() => (props.book.readProgress?.completed ? 1 : readPage(props.book)))
const coverSrc = computed(() => {
  const rev = props.coverRevision ? '?v=' + encodeURIComponent(props.coverRevision) : ''
  if (props.hasCustomCover) return bookThumbnail(props.book.id) + rev
  if (canRead.value && props.book.media.pagesCount > 0) return fullPage(props.book.id, 1)
  return readable(props.book) ? bookThumbnail(props.book.id) + rev : undefined
})

const kicker = computed(() => {
  const parts: string[] = []
  parts.push(isTankoubon.value ? (props.doujin.kind === 'anthology' ? '合志' : '单行本') : '同人志')
  if (isTankoubon.value && props.doujin.tankoubon?.publisher) parts.push(props.doujin.tankoubon.publisher)
  else if (props.doujin.parsed.event) parts.push(props.doujin.parsed.event)
  const date = props.doujin.tankoubon?.releaseDate || props.doujin.ext?.posted || props.book.metadata.releaseDate
  if (date) parts.push(date.slice(0, 10))
  if (props.doujin.pageCount) parts.push(`${props.doujin.pageCount} 页`)
  return parts.join(' · ')
})

const tocEntries = computed(() => (isTankoubon.value ? parseTankoubonToc(props.book.metadata.summary) : []))

const sortedOtherLanguages = computed(() => {
  const prefSet = new Set(preferredTranslators.value.map(s => s.toLowerCase()))
  return [...props.doujin.otherLanguages].sort((a, b) => {
    const aPref = a.translators.some(t => prefSet.has(t.toLowerCase())) ? 0 : 1
    const bPref = b.translators.some(t => prefSet.has(t.toLowerCase())) ? 0 : 1
    return aPref - bPref
  })
})

const relatedSecondBooks = computed(() => {
  const seen = new Set<string>()
  const merged = [
    ...props.doujin.related.sameCharacter.books,
    ...props.doujin.related.sameParody.books,
  ]
  return merged.filter(item => {
    if (seen.has(item.id)) return false
    seen.add(item.id)
    return true
  })
})

const blockedKeySet = computed(() => new Set(blockedTags.value.map(item => `${item.namespace}:${item.value}`)))
const suggestedTags = computed(() => filenameTags(props.doujin.parsed, props.book.metadata.tags))

function previewFilenameTags() {
  if (!suggestedTags.value.length) return
  filenameTagPreview.value = suggestedTags.value
  filenameTagError.value = ''
  filenameTagDialog.value?.showModal()
}

async function saveFilenameTags() {
  if (!props.admin || filenameTagBusy.value || !filenameTagPreview.value.length) return
  filenameTagBusy.value = true
  filenameTagError.value = ''
  try {
    const { metadata } = await getBook(props.book.id, controller.signal)
    if (controller.signal.aborted) return
    const additions = newTags(filenameTagPreview.value, metadata.tags)
    if (additions.length) {
      await editMetadata('books', props.book.id, { tags: [...metadata.tags, ...additions], tagsLock: true })
    }
    filenameTagDialog.value?.close()
    emit('changed')
  } catch (cause) {
    if (!controller.signal.aborted) filenameTagError.value = describeApiError(cause)
  } finally {
    filenameTagBusy.value = false
  }
}

function isBlocked(ns: string, val: string, serverBlocked: boolean) {
  return serverBlocked || blockedKeySet.value.has(`${ns.toLowerCase()}:${val.toLowerCase()}`)
}

function filterRouteForTag(ns: string, val: string) {
  const q = /\s/.test(val) ? `${ns}:"${val}"` : `${ns}:${val}`
  return {
    name: 'library',
    params: { id: props.doujin.libraryId },
    query: { dq: q },
  }
}

async function toggleBlockTag(ns: string, val: string) {
  if (tagBusy.value) return
  tagBusy.value = true
  tagActionStatus.value = ''
  const normNs = ns.trim().toLowerCase()
  const normVal = val.trim().toLowerCase()
  try {
    const exists = blockedTags.value.some(item => item.namespace === normNs && item.value === normVal)
    const next = exists
      ? blockedTags.value.filter(item => !(item.namespace === normNs && item.value === normVal))
      : [...blockedTags.value, { namespace: normNs, value: normVal }]
    await updatePreferences({ [DOUJIN_PREF_KEYS.blockedTags]: next })
    blockedTags.value = next
    tagActionStatus.value = exists ? `已取消屏蔽 ${normNs}:${normVal}` : `已加入屏蔽 ${normNs}:${normVal}`
    emit('changed')
  } catch (cause) {
    tagActionStatus.value = describeApiError(cause)
  } finally {
    tagBusy.value = false
  }
}

function startLongPress(ns: string, val: string) {
  window.clearTimeout(longPressTimer)
  longPressTimer = window.setTimeout(() => {
    void toggleBlockTag(ns, val)
  }, 550)
}

function cancelLongPress() {
  window.clearTimeout(longPressTimer)
}

function goTagFilter(ns: string, val: string) {
  void router.push(filterRouteForTag(ns, val))
}

onMounted(async () => {
  try {
    const prefs = await readPreferences(controller.signal)
    if (controller.signal.aborted) return
    blockedTags.value = parseBlockedTagsPref(prefs[DOUJIN_PREF_KEYS.blockedTags])
    preferredTranslators.value = parsePreferredTranslatorsPref(prefs[DOUJIN_PREF_KEYS.preferredTranslators])
  } catch {
    // Ignore preference read errors
  }
})
</script>

<template>
  <article class="dj-page" data-testid="doujin-detail">
    <nav class="dj-crumb">
      <slot name="source-link" />
      <RouterLink :to="libraryRoute()">书库</RouterLink>
      <template v-if="libraryName">
        <i>/</i>
        <RouterLink :to="libraryRoute(doujin.libraryId)">{{ libraryName }}</RouterLink>
      </template>
      <template v-if="doujin.parsed.circles[0]">
        <i>/</i>
        <RouterLink :to="circleRoute(doujin.parsed.circles[0], doujin.libraryId)">{{ doujin.parsed.circles[0] }}</RouterLink>
      </template>
      <i>/</i>
      <span>{{ displayTitle }}</span>
    </nav>

    <section class="dj-dhead">
      <div class="dj-dhead-cov">
        <CoverImage eager :src="coverSrc" />
      </div>
      <div>
        <span class="kicker">{{ kicker }}</span>
        <h1>{{ displayTitle }}</h1>
        <slot name="title-editor"><p class="orig">{{ doujin.originalFilename }}</p></slot>

        <dl class="dj-facts">
          <template v-if="!isTankoubon && doujin.parsed.circles.length">
            <dt>社团</dt>
            <dd>
              <template v-for="(circle, idx) in doujin.parsed.circles" :key="circle">
                <span v-if="idx > 0"> · </span>
                <RouterLink :to="circleRoute(circle, doujin.libraryId)">{{ circle }}</RouterLink>
              </template>
              <span v-if="doujin.related.sameCircle.totalCount > 0" class="meta">
                本库 {{ doujin.related.sameCircle.totalCount + 1 }} 本
              </span>
            </dd>
          </template>

          <template v-if="doujin.parsed.authors.length">
            <dt>作者</dt>
            <dd class="book-series">
              <template v-for="(author, idx) in doujin.parsed.authors" :key="author">
                <span v-if="idx > 0"> · </span>
                <RouterLink :to="authorRoute(author, doujin.libraryId)">{{ author }}</RouterLink>
              </template>
            </dd>
          </template>

          <template v-if="isTankoubon">
            <template v-if="doujin.tankoubon?.publisher">
              <dt>出版社</dt>
              <dd>
                <span>{{ doujin.tankoubon.publisher }}</span>
                <span v-if="doujin.tankoubon.publisherBookCount > 0" class="meta">
                  本库 {{ doujin.tankoubon.publisherBookCount }} 本
                </span>
              </dd>
            </template>
            <template v-if="doujin.tankoubon?.releaseDate || doujin.tankoubon?.isbn">
              <dt>发行日</dt>
              <dd>
                {{ [doujin.tankoubon?.releaseDate, doujin.tankoubon?.isbn ? 'ISBN ' + doujin.tankoubon.isbn : ''].filter(Boolean).join(' · ') }}
              </dd>
            </template>
          </template>

          <template v-else>
            <template v-if="doujin.parsed.parodies.length">
              <dt>原作</dt>
              <dd>
                <template v-for="(par, idx) in doujin.parsed.parodies" :key="par.value">
                  <span v-if="idx > 0"> · </span>
                  <RouterLink :to="doujinBrowseDetailRoute('parodies', par.value, doujin.libraryId)">
                    {{ par.nameZh || par.value }}
                  </RouterLink>
                </template>
                <span v-if="doujin.related.sameParody.totalCount > 0" class="meta">
                  本库 {{ doujin.related.sameParody.totalCount + 1 }} 本
                </span>
              </dd>
            </template>

            <template v-if="doujin.parsed.event">
              <dt>展会</dt>
              <dd>
                <RouterLink :to="doujinBrowseDetailRoute('events', doujin.parsed.event, doujin.libraryId)">
                  {{ doujin.parsed.eventLabel || doujin.parsed.event }}
                </RouterLink>
              </dd>
            </template>
          </template>

          <template v-if="doujin.parsed.language || doujin.parsed.translators.length || sortedOtherLanguages.length">
            <dt>语言</dt>
            <dd data-testid="doujin-other-lang">
              <span>{{ doujin.parsed.languageZh || doujin.parsed.language || '未知' }}</span>
              <template v-if="doujin.parsed.translators.length">
                <span> · 汉化 </span>
                <template v-for="(tr, idx) in doujin.parsed.translators" :key="tr">
                  <span v-if="idx > 0">、</span>
                  <RouterLink :to="doujinBrowseDetailRoute('translators', tr, doujin.libraryId)">{{ tr }}</RouterLink>
                </template>
              </template>
              <template v-if="sortedOtherLanguages.length">
                <span v-for="other in sortedOtherLanguages" :key="other.id" class="meta">
                  <RouterLink :to="bookRoute(other.id)">
                    {{ other.languageZh || other.language || '其他版本' }}<template v-if="other.translators[0]">（{{ other.translators[0] }}）</template> 也在库里 →
                  </RouterLink>
                </span>
              </template>
            </dd>
          </template>

          <template v-if="doujin.ext && (doujin.ext.ehGid || doujin.ext.rating !== null)">
            <dt>来源</dt>
            <dd>
              <a v-if="doujin.ext.ehUrl" :href="doujin.ext.ehUrl" target="_blank" rel="noreferrer">
                E 站 #{{ doujin.ext.ehGid }}
              </a>
              <span v-else-if="doujin.ext.ehGid">E 站 #{{ doujin.ext.ehGid }}</span>
              <span v-if="doujin.ext.rating !== null" class="meta">评分 {{ doujin.ext.rating.toFixed(1) }}</span>
            </dd>
          </template>
        </dl>

        <div class="dj-actions">
          <RouterLink v-if="canRead" class="dj-btn primary" :to="readerRoute(book.id, targetPage, readingContext)">
            {{ book.readProgress && !book.readProgress.completed ? '继续阅读' : '读' }}
          </RouterLink>
          <ReadingOptions v-if="canRead" :id="book.id" :page="targetPage" :context="readingContext" />
          <a
            v-if="canDownload(currentUser) && !book.deleted"
            class="dj-btn ghost"
            :href="'/api/v1/books/' + encodeURIComponent(book.id) + '/file'"
          >下载</a>
          <slot name="personal-actions" />
          <button v-if="admin && suggestedTags.length" type="button" class="dj-btn ghost" @click="previewFilenameTags">
            {{ t('doujinFilenameTags') }}
          </button>
          <CatalogManagement
            v-if="admin"
            entity="books"
            :id="book.id"
            :book="book"
            :library-name="libraryName"
            :display-title="doujin.title"
            @cover-changed="emit('cover-changed', $event)"
            @changed="emit('changed')"
          />
        </div>
        <p v-if="!readable(book)" class="fr-message">
          {{ t('unavailableBook') }}<template v-if="book.media.comment?.trim()"> {{ book.media.comment }}</template>
        </p>
      </div>
    </section>

    <dialog v-if="admin" ref="filenameTagDialog" class="filename-tag-dialog" aria-labelledby="filename-tags-title"
      @cancel="filenameTagBusy && $event.preventDefault()">
      <form @submit.prevent="saveFilenameTags">
        <h2 id="filename-tags-title">{{ t('doujinFilenameTags') }}</h2>
        <p>{{ t('doujinFilenameTagsHint') }}</p>
        <ul>
          <li v-for="tag in filenameTagPreview" :key="tag">{{ tag }}</li>
        </ul>
        <p v-if="filenameTagError" class="fr-message" role="alert">{{ filenameTagError }}</p>
        <div class="dj-actions">
          <button type="button" class="dj-btn ghost" autofocus :disabled="filenameTagBusy" @click="filenameTagDialog?.close()">{{ t('cancel') }}</button>
          <button type="submit" class="dj-btn primary" :disabled="filenameTagBusy">{{ t('doujinConfirmFilenameTags') }}</button>
        </div>
      </form>
    </dialog>
    <slot name="preview" />
    <ExternalDetails :book-id="book.id" :book-title="book.metadata.title || book.name" :book-pages="book.media.pagesCount"
      :series-id="book.seriesId" :admin="admin" />
    <slot name="reading-context" />

    <section v-if="doujin.tagGroups.length" class="dj-sec" data-testid="doujin-tags">
      <header class="dj-sec-head">
        <h2>标签</h2>
        <span class="meta">EhTag 中文名 · 点标签去筛选 · 长按或点「屏」加入屏蔽</span>
      </header>
      <p v-if="tagActionStatus" class="meta" role="status" style="margin-bottom: 8px">{{ tagActionStatus }}</p>
      <div class="dj-tagtbl">
        <div v-for="group in doujin.tagGroups" :key="group.namespace" class="dj-tagrow">
          <span class="k">{{ group.label }}</span>
          <span class="v">
            <span
              v-for="tag in group.tags"
              :key="group.namespace + ':' + tag.value"
              class="dj-tg-wrap"
              :class="{ blocked: isBlocked(group.namespace, tag.value, tag.blocked) }"
            >
              <button
                type="button"
                class="dj-tg"
                @click="goTagFilter(group.namespace, tag.value)"
                @pointerdown="startLongPress(group.namespace, tag.value)"
                @pointerup="cancelLongPress"
                @pointerleave="cancelLongPress"
              >
                {{ tag.nameZh || tag.value }} <small>{{ tag.libraryCount }}</small>
              </button>
              <button
                type="button"
                class="dj-tg-act"
                :title="isBlocked(group.namespace, tag.value, tag.blocked) ? '取消屏蔽' : '加入屏蔽'"
                :aria-label="(isBlocked(group.namespace, tag.value, tag.blocked) ? '取消屏蔽 ' : '加入屏蔽 ') + (tag.nameZh || tag.value)"
                :disabled="tagBusy"
                @click="toggleBlockTag(group.namespace, tag.value)"
              >{{ isBlocked(group.namespace, tag.value, tag.blocked) ? '解' : '屏' }}</button>
            </span>
          </span>
        </div>
      </div>
    </section>

    <section v-if="isTankoubon && tocEntries.length" class="dj-sec" data-testid="doujin-toc">
      <header class="dj-sec-head">
        <h2>收录篇目</h2>
        <span class="meta">来自 ComicInfo / 简介</span>
      </header>
      <ol class="dj-toc-list">
        <li v-for="(entry, idx) in tocEntries" :key="idx">
          <span>{{ entry.title }}</span>
          <span class="meta hide-s">{{ entry.magazine }}</span>
          <span class="meta">{{ entry.page }}</span>
        </li>
      </ol>
    </section>

    <section v-if="doujin.related.sameCircle.books.length" class="dj-sec" data-testid="doujin-related-circle">
      <header class="dj-sec-head">
        <h2>{{ isTankoubon ? '同作者的其他单行本' : '同社团的其他本' }}</h2>
        <span class="meta">按展会排</span>
        <span v-if="doujin.parsed.circles[0] || doujin.parsed.authors[0]" class="tools">
          <RouterLink
            class="meta"
            :to="isTankoubon && doujin.parsed.authors[0]
              ? authorRoute(doujin.parsed.authors[0], doujin.libraryId)
              : circleRoute(doujin.parsed.circles[0] || doujin.parsed.authors[0], doujin.libraryId)"
          >全部 {{ doujin.related.sameCircle.totalCount }} →</RouterLink>
        </span>
      </header>
      <div class="dj-strip">
        <RouterLink
          v-for="item in doujin.related.sameCircle.books"
          :key="item.id"
          class="dj-strip-item"
          :to="bookRoute(item.id)"
        >
          <CoverImage :src="bookThumbnail(item.id)" />
          <b>{{ item.title }}</b>
          <span class="meta">{{ item.event || item.releaseDate?.slice(0, 10) || '' }}</span>
        </RouterLink>
      </div>
    </section>

    <section v-if="relatedSecondBooks.length" class="dj-sec" data-testid="doujin-related-parody">
      <header class="dj-sec-head">
        <h2>{{ isTankoubon ? '同标签 · 相关作品' : '同原作 · 同角色' }}</h2>
        <span v-if="doujin.parsed.parodies[0]" class="tools">
          <RouterLink
            class="meta"
            :to="doujinBrowseDetailRoute('parodies', doujin.parsed.parodies[0].value, doujin.libraryId)"
          >{{ doujin.parsed.parodies[0].nameZh || doujin.parsed.parodies[0].value }} →</RouterLink>
        </span>
      </header>
      <div class="dj-strip">
        <RouterLink
          v-for="item in relatedSecondBooks"
          :key="item.id"
          class="dj-strip-item"
          :to="bookRoute(item.id)"
        >
          <CoverImage :src="bookThumbnail(item.id)" />
          <b>{{ item.title }}</b>
          <span class="meta">{{ item.event || item.circles[0] || '' }}</span>
        </RouterLink>
      </div>
    </section>
  </article>
</template>

<style scoped>
.filename-tag-dialog {
  margin: auto; padding: 20px; width: min(420px, calc(100% - 32px));
  max-height: calc(100% - 32px); overflow: auto; overflow-wrap: anywhere;
  border: 1px solid var(--line); background: var(--raised); color: var(--ink);
}
.filename-tag-dialog::backdrop { background: rgb(0 0 0 / 55%); }
.filename-tag-dialog ul { margin-block: 10px; padding-inline-start: 20px; }
</style>
