<script setup lang="ts">
import { RouterLink } from 'vue-router'
import { bookThumbnail, type Book } from '../../api/books'
import type { DisplayTitles } from '../../api/ext'
import { t } from '../../i18n'
import { bookRoute, bookTitle, readable } from '../../lib/catalog'
import CoverImage from '../catalog/CoverImage.vue'

defineProps<{ previous?: Book; next?: Book; titles: DisplayTitles }>()
</script>

<template>
  <nav v-if="previous || next" class="fr-section neighbors">
    <RouterLink v-if="previous" class="fr-panel neighbor" :to="bookRoute(previous.id)">
      <CoverImage :src="readable(previous) ? bookThumbnail(previous.id) : undefined" :unread="!previous.readProgress" />
      <span><span class="kicker">{{ t('previousVolume') }}</span><b>{{ bookTitle(previous, titles) }}</b></span>
    </RouterLink>
    <RouterLink v-if="next" class="fr-panel neighbor next" :to="bookRoute(next.id)">
      <span><span class="kicker">{{ t('nextVolume') }}</span><b>{{ bookTitle(next, titles) }}</b></span>
      <CoverImage :src="readable(next) ? bookThumbnail(next.id) : undefined" :unread="!next.readProgress" />
    </RouterLink>
  </nav>
</template>

<style scoped>
.neighbors { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 16px; }
.neighbor { display: grid; grid-template-columns: 42px minmax(0, 1fr); gap: 9px; align-items: center; }
.neighbor.next { grid-column: 2; grid-template-columns: minmax(0, 1fr) 42px; text-align: end; }
.neighbor b { display: block; }
@container room (max-width: 720px) {
  .neighbor { padding: 7px; grid-template-columns: 26px minmax(0, 1fr); gap: 5px; }
  .neighbor.next { grid-template-columns: minmax(0, 1fr) 26px; }
}
</style>
