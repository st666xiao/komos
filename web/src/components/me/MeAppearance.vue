<script setup lang="ts">
import { computed, ref } from 'vue'
import { RouterLink } from 'vue-router'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { roomPreferences, saveRoomPreferences } from '../../lib/room-preferences'
import { currentUser } from '../../router'
import { type ThemePreference } from '../../styles/theme'
import AppearanceEditor from './AppearanceEditor.vue'

const isAdmin = computed(() => Boolean(currentUser.value?.roles.includes('ADMIN')))

const modeOptions: Array<{ id: ThemePreference; label: string }> = [
  { id: 'system', label: t('meThemeSystem') },
  { id: 'paper', label: t('meThemePaper') },
  { id: 'ink', label: t('meThemeInk') },
]

const modeError = ref<{ next: ThemePreference; msg: string } | null>(null)
const motionError = ref<{ next: boolean; msg: string } | null>(null)

async function setColorMode(next: ThemePreference) {
  modeError.value = null
  const ok = await saveRoomPreferences({ theme: next })
  if (!ok && roomPreferences.saveError.value) {
    modeError.value = { next, msg: describeApiError(roomPreferences.saveError.value) }
  }
}

async function toggleMotion(next: boolean) {
  motionError.value = null
  const ok = await saveRoomPreferences({ motion: next })
  if (!ok && roomPreferences.saveError.value) {
    motionError.value = { next, msg: describeApiError(roomPreferences.saveError.value) }
  }
}

function onModeKeydown(event: KeyboardEvent) {
  const options = modeOptions.map(o => o.id)
  let idx = options.indexOf(roomPreferences.theme.value)
  if (idx < 0) idx = 0
  let nextIdx = -1
  if (event.key === 'ArrowRight' || event.key === 'ArrowDown') nextIdx = (idx + 1) % options.length
  else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') nextIdx = (idx - 1 + options.length) % options.length
  else if (event.key === 'Home') nextIdx = 0
  else if (event.key === 'End') nextIdx = options.length - 1
  if (nextIdx < 0) return
  event.preventDefault()
  void setColorMode(options[nextIdx])
  const group = (event.currentTarget as HTMLElement | null)?.closest('[role="radiogroup"]')
  const radios = group ? Array.from(group.querySelectorAll<HTMLElement>('[role="radio"]')) : []
  radios[nextIdx]?.focus()
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meAppearance') }}</h2>
    <p class="lede">{{ t('appearanceLeadUser') }}</p>

    <AppearanceEditor scope="me">
      <template #before-style>
        <section id="sec-mode" class="ap-sec">
          <header><h3>{{ t('meTheme') }}</h3></header>
          <div class="seg" role="radiogroup" :aria-label="t('meTheme')">
            <button
              v-for="item in modeOptions"
              :key="item.id"
              type="button"
              role="radio"
              :aria-checked="roomPreferences.theme.value === item.id"
              :tabindex="roomPreferences.theme.value === item.id ? 0 : -1"
              :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
              @click="setColorMode(item.id)"
              @keydown="onModeKeydown"
            >{{ item.label }}</button>
          </div>
          <p v-if="modeError" class="me-error" role="alert">
            {{ modeError.msg }}
            <button type="button" class="g5-inline-reset" @click="setColorMode(modeError.next)">{{ t('readerRetry') }}</button>
          </p>
          <p class="why">{{ t('appearanceModeWhy') }}</p>
        </section>
      </template>

      <template #style-header-extra>
        <RouterLink v-if="isAdmin" class="link" to="/admin/appearance">{{ t('appearanceManagePacksLink') }}</RouterLink>
        <span v-else class="meta">{{ t('appearanceWantNewStyleNote') }}</span>
      </template>

      <template #after-bg>
        <section id="sec-motion" class="ap-sec">
          <header><h3>{{ t('meMotionTitle') }}</h3></header>
          <div class="g5-row">
            <div>
              <b>{{ t('meMotion') }}</b>
              <p>{{ t('meMotionHint') }}</p>
              <p v-if="motionError" class="me-error" role="alert">
                {{ motionError.msg }}
                <button type="button" class="g5-inline-reset" @click="toggleMotion(motionError.next)">{{ t('readerRetry') }}</button>
              </p>
            </div>
            <div class="g5-ctl">
              <button
                type="button"
                role="switch"
                class="g5-sw"
                :class="{ on: roomPreferences.motion.value }"
                :aria-checked="roomPreferences.motion.value"
                :aria-label="t('meMotion')"
                :disabled="!roomPreferences.ready.value || roomPreferences.saving.value"
                @click="toggleMotion(!roomPreferences.motion.value)"
              />
            </div>
          </div>
        </section>
      </template>
    </AppearanceEditor>
  </section>
</template>
