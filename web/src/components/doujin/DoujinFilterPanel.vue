<script setup lang="ts">
import { computed, ref } from 'vue'
import type { DoujinFacetItem, DoujinFacets } from '../../api/doujin'
import {
  formatEventKindLabel,
  formatFlagLabel,
  formatNamespaceLabel,
  getTriState,
  type DoujinFilterState,
  type DoujinTriDimension,
} from '../../lib/doujin'

const props = defineProps<{
  filters: DoujinFilterState
  facets?: DoujinFacets
  total: number
  error?: string
}>()

const emit = defineEmits<{
  close: []
  toggle: [dim: DoujinTriDimension, value: string]
  toggleEventKind: [kind: string]
  eventRange: [key: 'eventFrom' | 'eventTo', value: string]
  pageRange: [key: 'minPages' | 'maxPages', value: number | null]
  clear: []
}>()

const parodyFind = ref('')
const charFind = ref('')
const creatorFind = ref('')
const translatorFind = ref('')
const tagFind = ref('')

function filterItems(items: DoujinFacetItem[] | undefined, query: string, limit = 16) {
  if (!items?.length) return []
  const q = query.trim().toLowerCase()
  const filtered = q
    ? items.filter(item =>
      item.value.toLowerCase().includes(q)
      || (item.nameZh && item.nameZh.toLowerCase().includes(q)),
    )
    : items
  return filtered.slice(0, limit)
}

const parodyItems = computed(() => filterItems(props.facets?.parodies, parodyFind.value))
const charItems = computed(() => filterItems(props.facets?.characters, charFind.value))
const circleItems = computed(() => filterItems(props.facets?.circles, creatorFind.value, 10))
const authorItems = computed(() => filterItems(props.facets?.authors, creatorFind.value, 10))
const translatorItems = computed(() => filterItems(props.facets?.translators, translatorFind.value, 12))

const tagNamespaces = ['female', 'male', 'mixed', 'other'] as const

const flattenedTags = computed(() => {
  const tagsMap = props.facets?.tags
  if (!tagsMap) return []
  const q = tagFind.value.trim().toLowerCase()
  const out: { key: string; ns: string; value: string; label: string; count: number }[] = []
  for (const ns of tagNamespaces) {
    for (const item of tagsMap[ns] ?? []) {
      const key = `${ns}:${item.value}`
      const label = item.nameZh || item.value
      if (q && !key.toLowerCase().includes(q) && !label.toLowerCase().includes(q)) continue
      out.push({ key, ns, value: item.value, label, count: item.count })
    }
  }
  return out.slice(0, 24)
})

const eventOptions = computed(() => {
  const events = props.facets?.events ?? []
  return [...events].sort((a, b) => a.sortOrder - b.sortOrder)
})

function chipClass(dim: DoujinTriDimension, value: string) {
  const st = getTriState(props.filters, dim, value)
  return { on: st === 'include', ex: st === 'exclude' }
}

function onPageInput(key: 'minPages' | 'maxPages', event: Event) {
  const raw = (event.target as HTMLInputElement).value.trim()
  if (!raw) {
    emit('pageRange', key, null)
    return
  }
  const num = Number(raw)
  if (Number.isFinite(num) && num >= 0) emit('pageRange', key, Math.floor(num))
}
</script>

<template>
  <aside class="dj-panel" aria-label="本子筛选" data-testid="doujin-filter-panel">
    <header>
      <h2>筛选</h2>
      <span class="meta">{{ total }} 本</span>
      <button type="button" class="x" aria-label="关闭筛选" @click="emit('close')">×</button>
    </header>

    <div class="body">
      <p v-if="error" class="meta" role="alert" style="padding: 8px 0">{{ error }}</p>
      <div v-if="$slots['book-options']" class="dj-fg"><slot name="book-options" /></div>

      <div class="dj-fg">
        <h3>
          原作
          <span v-if="filters.parody.length + filters.excludeParody.length" class="n">
            {{ filters.parody.length + filters.excludeParody.length }}
          </span>
          <small>parody</small>
        </h3>
        <input v-model="parodyFind" class="find" placeholder="找原作" aria-label="找原作">
        <div class="chips">
          <button
            v-for="item in parodyItems"
            :key="item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('parody', item.value)"
            @click="emit('toggle', 'parody', item.value)"
          >
            {{ item.nameZh || item.value }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>
          角色
          <span v-if="filters.character.length + filters.excludeCharacter.length" class="n">
            {{ filters.character.length + filters.excludeCharacter.length }}
          </span>
          <small>character</small>
        </h3>
        <input v-model="charFind" class="find" placeholder="找角色（会按原作缩小）" aria-label="找角色">
        <div class="chips">
          <button
            v-for="item in charItems"
            :key="item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('character', item.value)"
            @click="emit('toggle', 'character', item.value)"
          >
            {{ item.nameZh || item.value }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>
          社团 · 作者
          <span v-if="filters.group.length + filters.excludeGroup.length + filters.artist.length + filters.excludeArtist.length" class="n">
            {{ filters.group.length + filters.excludeGroup.length + filters.artist.length + filters.excludeArtist.length }}
          </span>
        </h3>
        <input v-model="creatorFind" class="find" placeholder="找社团或作者" aria-label="找社团或作者">
        <div class="chips">
          <button
            v-for="item in circleItems"
            :key="'g:' + item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('group', item.value)"
            @click="emit('toggle', 'group', item.value)"
          >
            <span class="ns">社团</span>{{ item.value }} <b>{{ item.count }}</b>
          </button>
          <button
            v-for="item in authorItems"
            :key="'a:' + item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('artist', item.value)"
            @click="emit('toggle', 'artist', item.value)"
          >
            <span class="ns">作者</span>{{ item.value }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>
          展会
          <span v-if="filters.eventKind.length + Number(Boolean(filters.eventFrom || filters.eventTo))" class="n">
            {{ filters.eventKind.length + Number(Boolean(filters.eventFrom || filters.eventTo)) }}
          </span>
        </h3>
        <div v-if="eventOptions.length" class="range">
          <select
            :value="filters.eventFrom"
            aria-label="起始展会"
            @change="emit('eventRange', 'eventFrom', ($event.target as HTMLSelectElement).value)"
          >
            <option value="">不限起始</option>
            <option v-for="ev in eventOptions" :key="ev.key" :value="ev.key">{{ ev.value }}</option>
          </select>
          <span class="meta">到</span>
          <select
            :value="filters.eventTo"
            aria-label="结束展会"
            @change="emit('eventRange', 'eventTo', ($event.target as HTMLSelectElement).value)"
          >
            <option value="">不限结束</option>
            <option v-for="ev in eventOptions" :key="ev.key" :value="ev.key">{{ ev.value }}</option>
          </select>
        </div>
        <div v-if="facets?.eventKinds?.length" class="chips" style="margin-top: 8px">
          <button
            v-for="kind in facets.eventKinds"
            :key="kind.value"
            type="button"
            class="dj-chip"
            :class="{ on: filters.eventKind.includes(kind.value) }"
            @click="emit('toggleEventKind', kind.value)"
          >
            {{ formatEventKindLabel(kind.value) }} <b>{{ kind.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>
          语言 · 汉化
          <span v-if="filters.language.length + filters.excludeLanguage.length + filters.translator.length + filters.excludeTranslator.length" class="n">
            {{ filters.language.length + filters.excludeLanguage.length + filters.translator.length + filters.excludeTranslator.length }}
          </span>
        </h3>
        <div class="chips">
          <button
            v-for="item in facets?.languages ?? []"
            :key="item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('language', item.value)"
            @click="emit('toggle', 'language', item.value)"
          >
            {{ item.nameZh || item.value }} <b>{{ item.count }}</b>
          </button>
        </div>
        <input v-model="translatorFind" class="find" style="margin-top: 8px" placeholder="找汉化组" aria-label="找汉化组">
        <div v-if="translatorItems.length" class="chips">
          <button
            v-for="item in translatorItems"
            :key="item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('translator', item.value)"
            @click="emit('toggle', 'translator', item.value)"
          >
            {{ item.value }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>
          女性 · 男性 · 混合 · 其他
          <span v-if="filters.tag.length + filters.excludeTag.length" class="n">
            {{ filters.tag.length + filters.excludeTag.length }}
          </span>
          <small>EhTag 中文名</small>
        </h3>
        <input v-model="tagFind" class="find" placeholder="找标签，例如 female:" aria-label="找标签">
        <div class="chips">
          <button
            v-for="item in flattenedTags"
            :key="item.key"
            type="button"
            class="dj-chip"
            :class="chipClass('tag', item.key)"
            @click="emit('toggle', 'tag', item.key)"
          >
            <span class="ns">{{ formatNamespaceLabel(item.ns) }}</span>{{ item.label }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div v-if="facets?.flags?.length" class="dj-fg">
        <h3>
          标记
          <span v-if="filters.flag.length + filters.excludeFlag.length" class="n">
            {{ filters.flag.length + filters.excludeFlag.length }}
          </span>
        </h3>
        <div class="chips">
          <button
            v-for="item in facets.flags"
            :key="item.value"
            type="button"
            class="dj-chip"
            :class="chipClass('flag', item.value)"
            @click="emit('toggle', 'flag', item.value)"
          >
            {{ item.nameZh || formatFlagLabel(item.value) }} <b>{{ item.count }}</b>
          </button>
        </div>
      </div>

      <div class="dj-fg">
        <h3>页数</h3>
        <div class="range">
          <input
            type="number"
            min="0"
            :value="filters.minPages ?? ''"
            placeholder="最少"
            aria-label="最少页数"
            @change="onPageInput('minPages', $event)"
          >
          <span class="meta">—</span>
          <input
            type="number"
            min="0"
            :value="filters.maxPages ?? ''"
            placeholder="最多"
            aria-label="最多页数"
            @change="onPageInput('maxPages', $event)"
          >
        </div>
      </div>
    </div>

    <footer>
      <span class="meta">点一次含 · 两次不含 · 三次取消</span>
      <button type="button" class="dj-btn sm ghost" @click="emit('clear')">清空</button>
      <button type="button" class="dj-btn sm primary" @click="emit('close')">看 {{ total }} 本</button>
    </footer>
  </aside>
</template>
