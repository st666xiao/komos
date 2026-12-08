<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { orderedUserLibraries } from '../../lib/client-settings'
import { t } from '../../i18n'

const route = useRoute()
const router = useRouter()
const library = computed({
  get: () => typeof route.query.library === 'string' ? route.query.library : '',
  set: (value: string) => {
    void router.replace({ query: { ...route.query, library: value || undefined, page: undefined } })
  },
})
</script>

<template>
  <select v-model="library" class="index-library" :aria-label="t('indexLibrary')">
    <option value="">{{ t('allLibraries') }}</option>
    <option v-for="item in orderedUserLibraries" :key="item.id" :value="item.id">
      {{ t('indexLibraryOnly', { name: item.name }) }}
    </option>
  </select>
</template>

<style scoped>
.index-library {
  min-height: 36px; max-width: 100%; padding: 4px 8px;
  border: 1px solid var(--line); background: var(--raised); color: var(--ink); font: inherit;
}
</style>
