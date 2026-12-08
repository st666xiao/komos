<script setup lang="ts">
import { RouterLink } from 'vue-router'
import type { Book } from '../../api/books'
import { t } from '../../i18n'
import { readable, readerRoute, readPage } from '../../lib/catalog'

defineProps<{ book: Book }>()
</script>

<template>
  <RouterLink v-if="readable(book)" class="catalog-direct-read fr-button primary"
    :to="readerRoute(book.id, book.readProgress?.completed ? 1 : readPage(book))">{{ t('shelfDirectRead') }}</RouterLink>
</template>

<style scoped>
.catalog-direct-read { display: none; }
@media (hover: hover) and (pointer: fine) {
  .catalog-direct-read {
    visibility: hidden; display: inline-flex; position: absolute; inset-inline-end: 8px; inset-block-end: 8px;
    z-index: 2; box-shadow: var(--shadow-sm);
  }
  :global(.catalog-card-actions:hover .catalog-direct-read),
  :global(.catalog-card-actions:focus-within .catalog-direct-read) { visibility: visible; }
}
</style>
