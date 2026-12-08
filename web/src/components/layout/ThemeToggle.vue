<script setup lang="ts">
import { currentUser } from '../../router'
import { roomPreferences, saveRoomPreferences } from '../../lib/room-preferences'
import { t } from '../../i18n'
import { theme, toggleTheme } from '../../styles/theme'
function toggle() {
  if (currentUser.value) void saveRoomPreferences({ theme: theme.value === 'paper' ? 'ink' : 'paper' })
  else toggleTheme()
}
</script>

<template>
  <button
    type="button"
    :aria-label="t('theme')"
    :aria-pressed="theme === 'paper'"
    :disabled="!!currentUser && (!roomPreferences.ready.value || roomPreferences.saving.value)"
    @click="toggle"
  >{{ t('themeShort') }}</button>
</template>

<style scoped>
button {
  border: 1px solid var(--line);
  border-radius: var(--btn-radius);
  background: var(--raised);
  padding: 5px 9px;
  color: var(--text);
  font: 12px/1.6 var(--sans);
  white-space: nowrap;
}
button:hover { border-color: var(--ink); }
</style>
