import { readonly, ref } from 'vue'
import { setAppearanceColorMode } from '../lib/appearance'

type Theme = 'paper' | 'ink'
export type ThemePreference = Theme | 'system'
const storageKey = 'komga-theme'
const media = window.matchMedia('(prefers-color-scheme: light)')
const currentTheme = ref<Theme>(media.matches ? 'paper' : 'ink')
let saved: Theme | undefined
let accountTheme: ThemePreference | undefined

function applyTheme() {
  const choice = accountTheme ?? saved
  currentTheme.value = !choice || choice === 'system' ? (media.matches ? 'paper' : 'ink') : choice
  document.documentElement.dataset.theme = currentTheme.value
  setAppearanceColorMode(currentTheme.value)
}

export function initializeTheme() {
  try {
    const value = localStorage.getItem(storageKey)
    if (value === 'paper' || value === 'ink') saved = value
  } catch {
    // Storage is optional.
  }
  applyTheme()
  media.addEventListener('change', applyTheme)
}

export const theme = readonly(currentTheme)

export function applyAccountTheme(preference?: ThemePreference) {
  accountTheme = preference
  applyTheme()
}

export function toggleTheme() {
  saved = theme.value === 'paper' ? 'ink' : 'paper'
  applyTheme()
  try { localStorage.setItem(storageKey, saved) } catch { /* Storage is optional. */ }
}
