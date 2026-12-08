import { useRoute, useRouter, type RouteLocationRaw } from 'vue-router'

export function useReaderNavigation(fallback?: RouteLocationRaw) {
  const route = useRoute()
  const router = useRouter()
  const source = typeof history.state?.readerSource === 'string' ? history.state.readerSource : undefined

  function closeReader() {
    if (source && history.state?.back === source) router.back()
    else void router.replace(source ?? fallback ?? { name: 'book', params: { id: route.params.id } })
  }

  return { closeReader, source }
}
