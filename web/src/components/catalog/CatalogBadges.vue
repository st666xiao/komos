<script setup lang="ts">
import { t } from '../../i18n'

defineProps<{ read?: boolean; unread?: number; favorite?: boolean; bad?: boolean }>()
</script>

<template>
  <span v-if="read || unread || favorite || bad" class="catalog-badges">
    <span v-if="bad" class="badge bad" role="img" :aria-label="t('shelfBadArchive')"
      :title="t('shelfBadArchive')">!</span>
    <span v-if="favorite" class="badge favorite" role="img" :aria-label="t('shelfFavorited')"
      :title="t('shelfFavorited')">♥</span>
    <span v-if="read" class="badge" role="img" :aria-label="t('read')" :title="t('read')">✓</span>
    <span v-else-if="unread" class="badge" role="img" :aria-label="t('shelfUnreadCount', { count: unread })"
      :title="t('shelfUnreadCount', { count: unread })">{{ unread }}</span>
  </span>
</template>

<style scoped>
.catalog-badges { position: absolute; inset-block-start: 8px; inset-inline-end: 5px; display: flex; gap: 3px; pointer-events: none; z-index: 1; }
.badge { display: grid; place-items: center; min-width: 22px; min-height: 22px; padding-inline: 4px; border-radius: 50%; border: 1px solid var(--ink); background: var(--raised); color: var(--ink); font: 700 12px var(--mono); }
.badge.favorite, .badge.bad { color: var(--hanko); }
</style>
