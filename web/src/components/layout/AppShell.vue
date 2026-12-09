<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { RouterLink, useRoute, useRouter } from 'vue-router'
import { describeApiError } from '../../api/client'
import { sources } from '../../api/plugins'
import { novelEnabled } from '../../api/novel'
import { currentUser, logoutCurrentUser } from '../../router'
import { t } from '../../i18n'
import { appearanceState, dismissMissingStyle, dismissedMissingStyles } from '../../lib/appearance'
import { libraryRoute } from '../../lib/catalog'
import { clientSettingsState, landingPrefs, pinnedUserLibraries } from '../../lib/client-settings'
import { landingRoute } from '../../lib/library-prefs'
import { schedulePosterRefresh } from '../../lib/poster-cache'
import SearchSuggestions from '../find-read/SearchSuggestions.vue'
import ThemeToggle from './ThemeToggle.vue'
import BrandLogo from '../brand/BrandLogo.vue'

const router = useRouter()
const route = useRoute()
const acctOpen = ref(false)
const acctContainer = ref<HTMLElement>()
const acctTrigger = ref<HTMLButtonElement>()
const libMenuOpen = ref(false)
const showShellMissingNotice = computed(() => {
  const missing = appearanceState.value.missingStyle
  if (!missing) return false
  if (route.name === 'me' && route.params.section === 'appearance') return false
  return !dismissedMissingStyles.value.has(missing)
})
const busy = ref(false)
const error = ref('')
const query = ref('')
const suggest = ref(false)
const searchInput = ref<HTMLInputElement>()
const suggestions = ref<InstanceType<typeof SearchSuggestions>>()

const searchIcon = 'M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0z M16 16l5 5'

const nav = computed(() => {
  const items: Array<{ label: 'today' | 'libraries' | 'novel' | 'sources' | 'search' | 'readlists' | 'me'; to: Record<string, unknown>; icon: string }> = [
    { label: 'today', to: { name: 'home' }, icon: 'M4 3h16v18H4z M8 7h8 M8 11h8 M8 15h5' },
    { label: 'libraries', to: { name: 'library', params: { id: 'all' } }, icon: 'M3 4h5v16H3z M10 4h5v16h-5z M17 4l4 1v15h-4z' },
  ]
  if (novelEnabled.value) {
    items.push({ label: 'novel', to: { name: 'novel-shelf' }, icon: 'M5 4h11a3 3 0 0 1 3 3v13H7a2 2 0 0 0-2 2z M5 17h14' })
  }
  if (sources.value.length) {
    items.push({ label: 'sources', to: { name: 'sources' }, icon: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z M3 12h18 M12 3c5 4 5 14 0 18 M12 3c-5 4-5 14 0 18' })
  }
  items.push(
    { label: 'search', to: { name: 'search' }, icon: searchIcon },
    { label: 'readlists', to: { name: 'readlists' }, icon: 'M8 6h12 M8 12h12 M8 18h12 M4 6h1 M4 12h1 M4 18h1' },
    { label: 'me', to: { name: 'me', params: { section: '' } }, icon: 'M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0z M4 21v-2a8 8 0 0 1 16 0v2' },
  )
  return items
})

const mainNav = computed(() => {
  const items: Array<{ label: 'today' | 'libraries' | 'novel' | 'sources' | 'collections' | 'readlists'; to: Record<string, unknown> }> = [
    { label: 'today', to: { name: 'home' } },
    { label: 'libraries', to: { name: 'library', params: { id: 'all' } } },
  ]
  if (novelEnabled.value) {
    items.push({ label: 'novel', to: { name: 'novel-shelf' } })
  }
  if (sources.value.length) items.push({ label: 'sources', to: { name: 'sources' } })
  items.push(
    { label: 'collections', to: { name: 'collections' } },
    { label: 'readlists', to: { name: 'readlists' } },
  )
  return items
})

const acctLinks = [
  { section: '', label: 'meOverview' },
  { section: 'appearance', label: 'meAppearance' },
  { section: 'display', label: 'meDisplay' },
  { section: 'reading', label: 'meReading' },
  { section: 'devices', label: 'meDevices' },
] as const

function selected(label: string) {
  if (label === 'libraries') return ['library', 'library-books', 'collection', 'collections', 'series', 'book', 'sieve', 'hidden', 'creators-authors', 'creators-circles', 'author', 'circle'].includes(String(route.name))
  if (label === 'sources') return Boolean(route.meta.sources)
  if (label === 'novel') return String(route.name ?? '').startsWith('novel-')
  if (label === 'collections') return ['collection', 'collections'].includes(String(route.name))
  if (label === 'readlists') return ['readlist', 'readlists'].includes(String(route.name))
  if (label === 'me') return ['me', 'admin', 'admin-match'].includes(String(route.name))
  return route.name === nav.value.find(item => item.label === label)?.to.name
}

watch(currentUser, (user, _, onCleanup) => {
  if (user) onCleanup(schedulePosterRefresh(user))
}, { immediate: true, flush: 'sync' })

watch(() => route.fullPath, () => {
  acctOpen.value = false
  libMenuOpen.value = false
  suggest.value = false
  error.value = ''
  // 外站页的 q 是外站搜索词，不放进全站搜索框。
  query.value = typeof route.query.q === 'string' && !String(route.name ?? '').startsWith('source') ? route.query.q : ''
}, { immediate: true })

function closeAcct(restoreFocus = false) {
  if (!acctOpen.value) return
  acctOpen.value = false
  error.value = ''
  if (restoreFocus) {
    void nextTick(() => acctTrigger.value?.focus())
  }
}

function onDocumentClick(event: MouseEvent) {
  if (!acctOpen.value) return
  const target = event.target as Node | null
  if (target && acctContainer.value?.contains(target)) return
  closeAcct(false)
}

function onAcctFocusout(event: FocusEvent) {
  const next = event.relatedTarget as Node | null
  if (next && !acctContainer.value?.contains(next)) {
    closeAcct(false)
  }
}

// 挂在 document 上：Safari 点按钮不给焦点，事件不会经过菜单容器。
function onDocumentKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') closeAcct(true)
  if (event.key !== '/' || event.defaultPrevented || event.isComposing
    || event.altKey || event.ctrlKey || event.metaKey || route.meta.immersive) return
  const target = event.target
  if (target instanceof Element && (target.closest('input, textarea, select')
    || (target instanceof HTMLElement && target.isContentEditable))) return
  const input = searchInput.value?.getClientRects().length ? searchInput.value : document.getElementById('catalog-search-input')
  if (input) {
    event.preventDefault()
    input.focus()
  }
}

onMounted(() => {
  document.addEventListener('click', onDocumentClick)
  document.addEventListener('keydown', onDocumentKeydown)
})

onUnmounted(() => {
  document.removeEventListener('click', onDocumentClick)
  document.removeEventListener('keydown', onDocumentKeydown)
})

function search(value = query.value) {
  suggest.value = false
  void router.push({ name: 'search', query: value.trim() ? { q: value.trim() } : {} })
}

function closeSuggestions() {
  searchInput.value?.focus()
  suggest.value = false
}

async function logout() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await logoutCurrentUser()
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="shell">
    <div class="bg-layer" aria-hidden="true"></div>
    <header class="top">
      <div class="wrap top-content">
        <RouterLink :to="{ name: 'home' }" class="brand" aria-label="Komos">
          <BrandLogo decorative />
        </RouterLink>
        <nav class="main-nav" :aria-label="t('mainNavigation')">
          <template v-for="item in mainNav" :key="item.label">
            <div
              v-if="item.label === 'libraries'"
              class="nav-lib-group"
              @keydown.esc.stop="libMenuOpen = false"
              @focusout="event => { if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) libMenuOpen = false }"
            >
              <RouterLink
                :to="item.to"
                :class="{ active: ['library', 'library-books', 'series', 'book', 'sieve', 'hidden', 'creators-authors', 'creators-circles', 'author', 'circle'].includes(String(route.name)) }"
              >
                {{ t(item.label) }}
              </RouterLink>
              <button
                type="button"
                class="nav-lib-trigger"
                :aria-expanded="libMenuOpen"
                :aria-label="t('navLibraryMenu')"
                @click="libMenuOpen = !libMenuOpen"
              >▾</button>
              <div v-if="libMenuOpen" class="nav-lib-menu" data-testid="library-menu">
                <RouterLink :to="libraryRoute()" @click="libMenuOpen = false">{{ t('allLibraries') }}</RouterLink>
                <RouterLink
                  v-for="lib in pinnedUserLibraries"
                  :key="lib.id"
                  :to="landingRoute(lib.id, landingPrefs[lib.id])"
                  @click="libMenuOpen = false"
                >{{ lib.name }}</RouterLink>
                <p v-if="clientSettingsState.libraries.value.length && !pinnedUserLibraries.length" class="nav-lib-empty meta">
                  {{ t('homeNoPinnedTitle') }} ·
                  <RouterLink :to="{ name: 'me', params: { section: 'display' } }" @click="libMenuOpen = false">{{ t('homeGoPin') }}</RouterLink>
                </p>
                <hr>
                <RouterLink :to="{ name: 'me', params: { section: 'display' } }" @click="libMenuOpen = false">{{ t('navManageLibraryOrder') }}</RouterLink>
              </div>
            </div>
            <RouterLink v-else :to="item.to" :class="{ active: selected(item.label) }">
              {{ t(item.label) }}
            </RouterLink>
          </template>
        </nav>
        <form class="search" role="search" @submit.prevent="search()"
          @keydown.esc.stop.prevent="closeSuggestions"
          @focusout="event => { if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) suggest = false }">
          <input ref="searchInput" v-model="query" type="search" maxlength="256" autocomplete="off"
            :aria-label="t('searchPlaceholder')" :placeholder="t('searchPlaceholder')" @focus="suggest = true" @input="suggest = true"
            @keydown.down="suggestions?.moveFocus($event, 1)" @keydown.up="suggestions?.moveFocus($event, -1)">
          <kbd aria-hidden="true">/</kbd>
          <SearchSuggestions ref="suggestions" :query="query" :active="suggest" @select="search" @open="suggest = false" />
          <button type="submit" :aria-label="t('search')">
            <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="searchIcon" /></svg>
          </button>
        </form>
        <RouterLink class="mobile-search" :to="{ name: 'search' }" :aria-label="t('search')">
          <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="searchIcon" /></svg>
        </RouterLink>
        <div class="top-tools">
          <ThemeToggle class="desktop-theme" />
          <div
            ref="acctContainer"
            class="acct"
            @focusout="onAcctFocusout"
          >
            <button
              ref="acctTrigger"
              type="button"
              :class="{ active: selected('me') }"
              :aria-expanded="acctOpen"
              aria-controls="acct-menu"
              @click="acctOpen = !acctOpen"
            >{{ t('meMenuTrigger') }}</button>
            <div v-if="acctOpen" id="acct-menu" class="acct-menu">
              <div class="w">{{ currentUser?.email }}</div>
              <RouterLink v-if="currentUser?.roles.includes('ADMIN')" to="/admin" @click="acctOpen = false">{{ t('admin') }}</RouterLink>
              <RouterLink
                v-for="item in acctLinks"
                :key="item.label"
                :to="{ name: 'me', params: { section: item.section } }"
                @click="acctOpen = false"
              >{{ t(item.label) }}</RouterLink>
              <hr>
              <button type="button" :disabled="busy" @click="logout">{{ t('logout') }}</button>
              <p v-if="error" class="acct-error" role="alert">{{ error }}</p>
            </div>
          </div>
        </div>
      </div>
    </header>
    <main class="wrap content">
      <p v-if="showShellMissingNotice" class="shell-missing-note" role="status">
        <span>{{ t('appearanceDeletedNotice', { name: appearanceState.missingStyle ?? '' }) }}</span>
        <button type="button" class="link" @click="dismissMissingStyle(appearanceState.missingStyle ?? '')">
          {{ t('appearanceAcknowledge') }}
        </button>
      </p>
      <slot />
    </main>
    <nav class="mobile-nav" :aria-label="t('navigation')">
      <RouterLink v-for="item in nav" :key="item.label" :to="item.to" custom v-slot="{ href, navigate }">
        <a :href="href" :aria-current="selected(item.label) ? 'page' : undefined" @click="navigate">
          <svg viewBox="0 0 24 24" aria-hidden="true"><path :d="item.icon" /></svg>{{ t(item.label) }}
        </a>
      </RouterLink>
    </nav>
  </div>
</template>

<style scoped>
.shell { container: room / inline-size; min-height: 100dvh; background-image: linear-gradient(var(--grid) 1px, transparent 1px), linear-gradient(90deg, var(--grid) 1px, transparent 1px); background-size: 28px 28px; }
.bg-layer { position: fixed; inset: 0; z-index: 0; display: none; pointer-events: none; background-position: center; }
[data-bg="image"] .bg-layer { display: block; background-image: var(--bg-image); background-size: var(--bg-size, cover); }
[data-bg="image"] .content { position: relative; background: color-mix(in srgb, var(--paper) var(--sheet, 94%), transparent); min-height: calc(100dvh - 65px); }
[data-bg="image"] .top { position: relative; z-index: 26; background: var(--paper); }
[data-bg="image"] .shell, [data-bg="plain"] .shell { background-image: none; }
.shell-missing-note { display: flex; flex-wrap: wrap; gap: 4px 12px; align-items: center; margin-bottom: 14px; padding: 8px 12px; border-inline-start: 3px solid var(--warn); background: var(--raised); font-size: 13px; }
.shell-missing-note .link { color: var(--hanko); border-bottom: 1px solid currentColor; font-size: 12px; }
.wrap { max-width: 1240px; margin: auto; padding-inline: 32px; }
.top { border-bottom: 1px solid var(--line); }
.top-content { height: 64px; display: flex; align-items: center; gap: clamp(12px, 1.8cqw, 24px); }
.main-nav { display: flex; align-self: stretch; gap: clamp(12px, 1.8cqw, 21px); white-space: nowrap; }
.main-nav a { display: grid; place-content: center; border-bottom: 2px solid transparent; color: var(--dim); }
.main-nav a:hover, .main-nav .active { border-color: var(--hanko); color: var(--text); }
.nav-lib-group { position: relative; display: flex; align-items: stretch; gap: 2px; }
.nav-lib-trigger { padding: 0 4px; color: var(--dim); font-size: 11px; border-bottom: 2px solid transparent; }
.nav-lib-trigger:hover, .nav-lib-trigger[aria-expanded="true"] { color: var(--hanko); }
.nav-lib-menu { position: absolute; top: calc(100% + 2px); left: 0; z-index: 25; min-width: 196px; padding: 6px 0; background: var(--paper); border: 2px solid var(--ink); box-shadow: var(--shadow); }
.main-nav .nav-lib-menu a { display: block; padding: 8px 14px; border-bottom: 0; color: var(--text); text-align: start; }
.main-nav .nav-lib-menu a:hover { background: var(--raised); color: var(--hanko); }
.nav-lib-menu hr { border: 0; border-top: 1px solid var(--line); margin: 6px 0; }
.nav-lib-empty { padding: 6px 14px; white-space: normal; }
.main-nav .nav-lib-empty a { display: inline; padding: 0; color: var(--hanko); text-decoration: underline; }
.brand { display: flex; align-items: center; height: 30px; color: var(--text); }
.brand .brand-logo { width: auto; height: 100%; }
svg { width: 20px; height: 20px; fill: none; stroke: currentColor; stroke-width: 1.5; }
.search { display: flex; position: relative; flex: 1; max-width: 430px; min-width: 0; margin-inline-start: auto; }
.search input { width: 100%; height: 38px; background: var(--raised); border: 1px solid var(--line); padding: 0 64px 0 12px; }
.search kbd { position: absolute; inset: 9px 38px auto auto; padding-inline: 5px; border: 1px solid var(--line); color: var(--dim); font: 11px/18px var(--mono); pointer-events: none; }
.search > button { position: absolute; right: 0; display: grid; place-items: center; height: 38px; width: 38px; color: var(--dim); }
.search > button:hover { color: var(--hanko); }
.top-tools { display: flex; gap: 10px; align-items: center; }
.acct { position: relative; }
.acct > button { display: flex; gap: 6px; align-items: center; padding: 8px; min-height: 40px; white-space: nowrap; }
.acct > button.active { box-shadow: inset 0 -2px var(--hanko); }
.acct > button:hover, .acct > button[aria-expanded="true"] { color: var(--hanko); }
.acct-menu { position: absolute; right: 0; top: calc(100% + 6px); z-index: 30; width: 220px; padding: 6px 0; background: var(--raised); border: 2px solid var(--ink); box-shadow: var(--shadow); }
.acct-menu .w { padding: 4px 14px 8px; font: 11px/1.5 var(--mono); color: var(--dim); overflow-wrap: anywhere; border-bottom: 1px solid var(--line); margin-bottom: 6px; }
.acct-menu :is(a, button) { display: block; width: 100%; text-align: start; padding: 8px 14px; }
.acct-menu :is(a, button):hover { background: var(--raised-2); color: var(--hanko); }
.acct-menu hr { border: 0; border-top: 1px solid var(--line); margin: 6px 0; }
.acct-error { padding: 6px 14px; color: var(--error-text); font-size: 12px; overflow-wrap: anywhere; }
.mobile-search, .mobile-nav { display: none; }
.content { padding-block: 30px; }
@container room (max-width: 720px) {
  .wrap { padding-inline: 18px; }
  .top-content { height: 56px; gap: 10px; }
  .brand { height: 26px; }
  .search, .main-nav, .top-tools, .desktop-theme { display: none; }
  .mobile-search { display: grid; place-items: center; width: 42px; height: 42px; margin-inline-start: auto; }
  .content { padding-bottom: calc(72px + env(safe-area-inset-bottom)); }
  .mobile-nav { display: flex; position: fixed; inset: auto 0 0; z-index: 6; background: var(--raised); border-top: 1px solid var(--line); padding-bottom: env(safe-area-inset-bottom); }
  .mobile-nav a { display: grid; place-content: center; justify-items: center; gap: 2px; flex: 1; min-height: 54px; color: var(--dim); font-size: 11px; }
  .mobile-nav a[aria-current=page] { color: var(--hanko); box-shadow: inset 0 2px var(--hanko); }
}
</style>
