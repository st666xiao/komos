<script setup lang="ts">
import { RouterLink } from 'vue-router'
import { t } from '../../i18n'
import { readerRoute } from '../../lib/catalog'
import ManagementMenu from './ManagementMenu.vue'

defineProps<{ id: string; page: number; context?: unknown }>()
</script>

<template>
  <ManagementMenu class="reading-options" :label="t('readingOptions')" v-slot="{ close }">
    <RouterLink class="fr-button" :to="readerRoute(id, page, context, true)" @click="close()">
      {{ t('readerIncognito') }}
    </RouterLink>
  </ManagementMenu>
</template>

<style scoped>
.reading-options :deep(.fr-menu) { min-width: max-content; inset-inline-start: auto; inset-inline-end: 0; }
@container room (max-width: 720px) {
  .reading-options :deep(.fr-menu) { inset-inline: 0; min-width: 0; }
}
</style>
