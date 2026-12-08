<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { RouterLink, useRoute } from 'vue-router'
import { listNovelSources } from '../../api/novel'
import { sourceStatusInfo } from '../../lib/novel'
import { currentUser } from '../../router'

const props = withDefaults(defineProps<{
  shelfUpdatesCount?: number
  attentionOverride?: boolean
}>(), {
  shelfUpdatesCount: undefined,
  attentionOverride: undefined,
})

const route = useRoute()
const isAdmin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))
const fetchedAttention = ref(false)
const controller = new AbortController()

onUnmounted(() => controller.abort())

onMounted(async () => {
  if (!isAdmin.value || props.attentionOverride !== undefined) return
  try {
    const res = await listNovelSources({ status: 'all' }, controller.signal)
    if (controller.signal.aborted) return
    fetchedAttention.value = res.items.some(item => sourceStatusInfo(item).needsAttention)
  } catch {
    // non-fatal badge check
  }
})

const hasAttention = computed(() => props.attentionOverride ?? fetchedAttention.value)
const activeTab = computed(() => {
  const name = String(route.name ?? '')
  if (name === 'novel-search') return 'search'
  if (name === 'novel-explore') return 'explore'
  if (name === 'novel-sources' || name === 'novel-sources-import') return 'sources'
  return 'shelf'
})
</script>

<template>
  <nav class="subnav novel-subnav" aria-label="小说分区">
    <RouterLink :to="{ name: 'novel-shelf' }" :class="{ on: activeTab === 'shelf' }">
      书架<b v-if="shelfUpdatesCount && shelfUpdatesCount > 0">{{ shelfUpdatesCount }}</b>
    </RouterLink>
    <RouterLink :to="{ name: 'novel-search' }" :class="{ on: activeTab === 'search' }">搜书</RouterLink>
    <RouterLink :to="{ name: 'novel-explore' }" :class="{ on: activeTab === 'explore' }">发现</RouterLink>
    <RouterLink v-if="isAdmin" :to="{ name: 'novel-sources' }" :class="{ on: activeTab === 'sources' }">
      书源<b v-if="hasAttention">!</b>
    </RouterLink>
  </nav>
</template>
