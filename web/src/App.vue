<script setup lang="ts">
import { defineAsyncComponent, watch } from 'vue'
import { RouterView, type RouteLocationNormalizedLoaded } from 'vue-router'
import { novelEnabled } from './api/novel'
import AppShell from './components/layout/AppShell.vue'
import NovelVerificationModal from './components/novel/NovelVerificationModal.vue'
import { t } from './i18n'
import { loadClientSettings } from './lib/client-settings'
import { loadRoomPreferences } from './lib/room-preferences'
import { SPLASH_SESSION_KEYS } from './lib/splash-settings'
import { loadInstalledThemes, loadPublicSiteTheme } from './lib/themes'
import { currentUser, navigationError } from './router'

const SplashScreen = defineAsyncComponent(() => import('./components/splash/SplashScreen.vue'))

watch(() => currentUser.value?.id, (id, prev) => {
  if (id && !prev && typeof window !== 'undefined' && window.location.pathname === '/login') {
    try {
      sessionStorage.setItem(SPLASH_SESSION_KEYS.seen, '1')
    } catch {
      // ignore
    }
  }
  void loadRoomPreferences(id)
  void loadClientSettings(id)
  if (id) {
    void loadInstalledThemes(id)
  } else {
    void loadInstalledThemes(undefined)
    void loadPublicSiteTheme()
  }
}, { immediate: true, flush: 'sync' })

function viewKey(route: RouteLocationNormalizedLoaded) {
  if (route.name === 'source-reader') return JSON.stringify([route.path, route.query.key, route.query.chapter])
  if (route.name === 'source-item') return JSON.stringify([route.path, route.query.key])
  return route.name === 'admin' ? 'admin' : route.path
}

function reload() {
  window.location.reload()
}
</script>

<template>
  <main v-if="navigationError" class="notice">
    <p role="alert">{{ navigationError }}</p>
    <button type="button" @click="reload">{{ t('reopen') }}</button>
  </main>
  <RouterView v-else v-slot="{ Component, route }">
    <AppShell v-if="Component && !route.meta.public && !route.meta.immersive">
      <Transition name="print-page" mode="out-in">
        <component :is="Component" :key="viewKey(route)" />
      </Transition>
    </AppShell>
    <component :is="Component" v-else-if="Component" :key="viewKey(route)" />
    <p v-else class="notice" role="status">{{ t('opening') }}</p>
  </RouterView>
  <NovelVerificationModal v-if="currentUser && novelEnabled" />
  <SplashScreen v-if="currentUser" />
</template>

<style scoped>
.notice { padding: 24px; }
.notice button { border: 1px solid var(--ink); border-radius: var(--btn-radius); margin-top: 8px; padding: 5px 12px; }

.print-page-enter-active { animation: reveal-page 420ms var(--snap) both; }
@keyframes reveal-page {
  from { opacity: .65; clip-path: inset(0 0 8% 0); translate: 0 5px; }
  to { opacity: 1; clip-path: inset(0); translate: 0; }
}
@media (prefers-reduced-motion: reduce) { .print-page-enter-active { animation: none; } }
</style>
