<script setup lang="ts">
import { computed } from 'vue'
import { RouterLink } from 'vue-router'
import { bookThumbnail } from '../../api/books'
import type { DoujinBookCard } from '../../api/doujin'
import { authorRoute, bookRoute, circleRoute, doujinBrowseDetailRoute } from '../../lib/catalog'
import { formatFlagLabel, shortLanguageMark } from '../../lib/doujin'
import { cleanTitle } from '../../lib/title'
import CoverImage from '../catalog/CoverImage.vue'
import { t } from '../../i18n'

const props = withDefaults(defineProps<{
  book: DoujinBookCard
  preferredMatch?: boolean
  otherVersionCount?: number
  list?: boolean
}>(), {
  preferredMatch: false,
  otherVersionCount: 0,
})

const displayTitle = computed(() => cleanTitle(props.book.title) || props.book.title)
const langMark = computed(() => shortLanguageMark(props.book.language, props.book.languageZh))
const primaryParody = computed(() => props.book.parodies[0])
const visibleFlags = computed(() => props.book.flags.slice(0, 2))
const circle = computed(() => props.book.circles[0] ?? '')
const author = computed(() => props.book.authors[0] ?? '')
const arrival = computed(() => props.book.readStatus === 'UNREAD' && !props.book.hasReadProgress ? props.book.createdAt : undefined)
</script>

<template>
  <article class="dj-card" data-testid="doujin-card">
    <RouterLink v-if="list" :to="bookRoute(book.id)" class="wall-list-row">
      <CoverImage :src="bookThumbnail(book.id)" :unread="book.readStatus === 'UNREAD'" :new-since="arrival" small-ribbon />
      <span class="wall-row-title"><strong>{{ displayTitle }}</strong></span>
      <span class="wall-row-author">{{ book.authors.length ? book.authors.join(' · ') : circle }}</span>
      <span class="meta">{{ t('seriesVolumePageCount', { pages: book.pageCount }) }}</span>
      <span class="meta">{{ t(book.readStatus === 'READ' ? 'read' : book.readStatus === 'IN_PROGRESS' ? 'reading' : 'unread') }}</span>
    </RouterLink>
    <template v-else>
      <RouterLink
        class="dj-card-cov"
        :class="{ read: book.readStatus === 'READ' }"
        :to="bookRoute(book.id)"
        :aria-label="displayTitle"
      >
        <CoverImage :src="bookThumbnail(book.id)" :unread="book.readStatus === 'UNREAD'" :new-since="arrival" />
        <span v-if="book.event" class="ev">{{ book.event }}</span>
        <span v-if="book.pageCount" class="pg">{{ book.pageCount }}P</span>
      </RouterLink>

      <RouterLink class="title" :to="bookRoute(book.id)">{{ displayTitle }}</RouterLink>

      <span v-if="circle || author" class="who">
        <template v-if="circle">
          <RouterLink :to="circleRoute(circle, book.libraryId)">{{ circle }}</RouterLink>
        </template>
        <template v-if="circle && author">
          （<RouterLink :to="authorRoute(author, book.libraryId)">{{ author }}</RouterLink>）
        </template>
        <template v-else-if="author">
          <RouterLink :to="authorRoute(author, book.libraryId)">{{ author }}</RouterLink>
        </template>
      </span>

      <div class="marks">
        <span v-if="langMark" class="dj-mk lang">{{ langMark }}</span>
        <RouterLink
          v-if="primaryParody"
          class="dj-mk par"
          :to="doujinBrowseDetailRoute('parodies', primaryParody.value, book.libraryId)"
        >{{ primaryParody.nameZh || primaryParody.value }}</RouterLink>
        <span v-for="flag in visibleFlags" :key="flag" class="dj-mk">{{ formatFlagLabel(flag) }}</span>
        <span v-if="preferredMatch && book.translators[0]" class="dj-mk pref">偏好 · {{ book.translators[0] }}</span>
        <span v-else-if="book.translators[0]" class="dj-mk">{{ book.translators[0] }}</span>
        <span v-if="otherVersionCount > 0" class="dj-mk">+{{ otherVersionCount }} 版</span>
      </div>
    </template>
  </article>
</template>
