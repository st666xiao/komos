<script setup lang="ts">
import { useRoute } from 'vue-router'
import { t } from '../../i18n'
import { wallFeeds, wallLayouts, type WallCounts, type WallFeed, type WallLayout } from '../../lib/shelf-wall'

defineProps<{ layout: WallLayout; counts: WallCounts; feed?: WallFeed; disabled?: boolean }>()
const emit = defineEmits<{ layout: [WallLayout] }>()
const route = useRoute()
</script>

<template>
  <div class="wall-tools">
    <div class="wall-overview">
      <template v-for="(label, key) in wallFeeds" :key="key">
        <RouterLink v-if="counts[key]" class="g1b-chip" :class="{ on: feed === key }"
          :aria-current="feed === key ? 'true' : undefined"
          :to="{ path: route.path, query: { ...route.query, overview: feed === key ? undefined : key } }">
          {{ t(label) }} <b>{{ counts[key] }}</b>
        </RouterLink>
      </template>
      <RouterLink v-if="feed && counts[feed] === 0" class="g1b-chip"
        :to="{ path: route.path, query: { ...route.query, overview: undefined } }">
        {{ t('wallClearFeed', { name: t(wallFeeds[feed]) }) }}
      </RouterLink>
    </div>
    <div class="g1b-seg" role="group" :aria-label="t('wallLayout')">
      <button v-for="(label, mode) in wallLayouts" :key="mode" type="button" :aria-pressed="layout === mode"
        :disabled="disabled" @click="emit('layout', mode)">{{ t(label) }}</button>
    </div>
  </div>
</template>

<style scoped>
.wall-tools, .wall-overview { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; }
.wall-tools { justify-content: space-between; row-gap: 10px; margin-block: 0 14px; }
.wall-tools > .g1b-seg { margin-inline-start: auto; }
.wall-overview .g1b-chip { display: inline-flex; align-items: center; gap: 5px; }
</style>
