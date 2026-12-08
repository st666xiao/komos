<script setup lang="ts">
import { computed } from 'vue'
import type { EpubPosition, RawWebPubLink } from '../../lib/epub'
import { locatorToPosition } from '../../lib/epub'

const props = withDefaults(defineProps<{
  items: RawWebPubLink[]
  positions: EpubPosition[]
  currentHref: string
  currentPosition: number
  showPosition?: boolean
}>(), { showPosition: true })

const emit = defineEmits<{
  select: [href: string]
}>()

const currentClean = computed(() => {
  const hash = props.currentHref.indexOf('#')
  return hash >= 0 ? props.currentHref.slice(0, hash) : props.currentHref
})

const rows = computed(() =>
  props.items.map((item, idx) => {
    const href = item.href
    const hash = href ? href.indexOf('#') : -1
    const clean = href ? (hash >= 0 ? href.slice(0, hash) : href) : ''
    return {
      key: (href ?? '') + idx,
      item,
      clean,
      startPos: href ? locatorToPosition(props.positions, href, 0) : undefined,
    }
  }),
)
</script>

<template>
  <ol class="epub-toc">
    <li v-for="row in rows" :key="row.key">
      <a
        v-if="row.item.href"
        href="#"
        :class="row.clean === currentClean ? 'now' : (row.startPos !== undefined && row.startPos < currentPosition ? 'read' : '')"
        :aria-current="row.clean === currentClean ? 'true' : undefined"
        @click.prevent="emit('select', row.item.href)"
      >
        <span>{{ row.item.title || row.item.href }}</span>
        <span class="epub-toc-pos" v-if="showPosition && row.startPos">p {{ row.startPos }}</span>
      </a>
      <span v-else class="epub-toc-heading">{{ row.item.title }}</span>
      <EpubTocTree
        v-if="row.item.children?.length"
        :items="row.item.children"
        :positions="positions"
        :current-href="currentHref"
        :current-position="currentPosition"
        :show-position="showPosition"
        @select="emit('select', $event)"
      />
    </li>
  </ol>
</template>
