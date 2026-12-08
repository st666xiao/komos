<script setup lang="ts">
import { bookThumbnail, type Book } from '../../api/books'
import type { DisplayTitles } from '../../api/ext'
import { bookRoute, bookTitle } from '../../lib/catalog'
import { bookArrival } from '../../lib/wall-arrivals'
import CoverImage from '../catalog/CoverImage.vue'

defineProps<{ books: Book[]; titles: DisplayTitles }>()
</script>

<template>
  <div class="book-strip">
    <RouterLink v-for="book in books" :key="book.id" :to="bookRoute(book.id)">
      <CoverImage :src="bookThumbnail(book.id)" :unread="!book.readProgress" :new-since="bookArrival(book)" />
      <strong>{{ bookTitle(book, titles) }}</strong>
    </RouterLink>
  </div>
</template>

<style scoped>
.book-strip { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, calc(102px + var(--poster-min) - 108px)), 1fr)); gap: calc(12px + var(--gap) - 16px); }
a { min-width: 0; }
a > span { border: 1px solid var(--ink); box-shadow: 2px 2px var(--line); }
strong { display: block; margin-top: 6px; font: 600 13px/1.35 var(--serif); overflow-wrap: anywhere; }
a:hover { color: var(--hanko); }
@container edition (max-width: 650px) {
  .book-strip { grid-template-columns: repeat(auto-fill, minmax(min(100%, calc(78px + var(--poster-min) - 108px)), 1fr)); }
}
</style>
