import { computed, ref, watch, type ComputedRef, type Ref } from 'vue'
import { useRoute } from 'vue-router'
import { describeApiError } from '../api/client'
import { updatePreferences } from '../api/personal'
import { pinnedUserLibraries } from './client-settings'

export const wallLayouts = { large: 'wallLargeCovers', covers: 'covers', list: 'listView' } as const
export type WallLayout = keyof typeof wallLayouts
export const wallFeeds = { 'on-deck': 'wallOnDeck', new: 'wallNew', updated: 'wallUpdated', read: 'wallRead' } as const
export type WallFeed = keyof typeof wallFeeds
export type WallCounts = Partial<Record<WallFeed, number>>

export function wallLibraryScope(id: string) {
  if (id === 'all') return undefined
  // Empty pinned scope must return no results, even before settings have loaded.
  return id === 'pinned' ? pinnedUserLibraries.value.map(library => library.id).join(',') : id
}

export function useWallLayout(id: string) {
  const key = 'shelfLayout.' + id
  const layout = ref<WallLayout>('covers')
  const savingLayout = ref(false)
  const layoutError = ref('')
  function restoreLayout(prefs: Record<string, unknown>) {
    const saved = prefs[key]
    if (typeof saved === 'string' && Object.hasOwn(wallLayouts, saved)) layout.value = saved as WallLayout
  }
  async function saveLayout(next: WallLayout) {
    if (savingLayout.value || next === layout.value) return
    savingLayout.value = true
    layoutError.value = ''
    try {
      await updatePreferences({ [key]: next })
      layout.value = next
    } catch (cause) {
      layoutError.value = describeApiError(cause)
    } finally {
      savingLayout.value = false
    }
  }
  return { layout, layoutError, savingLayout, restoreLayout, saveLayout }
}

export function useWallOverview(
  enabled: Ref<boolean>,
  libraryScope: ComputedRef<string | undefined>,
  loadCount: (feed: WallFeed, signal: AbortSignal) => Promise<number>,
  refresh?: Ref<number>,
  criteria?: ComputedRef<string>,
) {
  const route = useRoute()
  const feed = computed(() => {
    const value = route.query.overview
    return typeof value === 'string' && Object.hasOwn(wallFeeds, value) ? value as WallFeed : undefined
  })
  const counts = ref<WallCounts>({})
  watch([enabled, libraryScope, () => refresh?.value, () => criteria?.value], async (_, __, onCleanup) => {
    counts.value = {}
    if (!enabled.value || libraryScope.value === '') return
    const request = new AbortController()
    onCleanup(() => request.abort())
    await Promise.all((Object.keys(wallFeeds) as WallFeed[]).map(async key => {
      try {
        const total = await loadCount(key, request.signal)
        if (!request.signal.aborted) counts.value[key] = total
      } catch {
        // The wall and the other overview links still work if a count fails.
      }
    }))
  }, { immediate: true })
  return { feed, counts }
}
