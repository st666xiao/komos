<script setup lang="ts">
import { ref, watch } from 'vue'
import { t } from '../../i18n'

const props = defineProps<{ title: string; cover?: string | null; saved?: boolean; percent?: number }>()
const failed = ref(false)
watch(() => props.cover, () => { failed.value = false })
</script>

<template>
  <span class="source-cover">
    <img v-if="cover && !failed" :src="cover" alt="" loading="lazy" @error="failed = true">
    <span v-else class="source-cover-fallback" aria-hidden="true">{{ title }}</span>
    <span v-if="saved" class="source-have">{{ t('sourceAlreadySaved') }}</span>
    <span v-if="percent !== undefined" class="source-progress" aria-hidden="true">
      <i :style="{ width: percent + '%' }" />
    </span>
  </span>
</template>
