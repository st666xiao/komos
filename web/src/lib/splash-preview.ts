import { shallowRef } from 'vue'
import type { SplashStyle } from './splash-settings.ts'

/** 设置页点「看一眼」时放一次开屏；数字只用来区分每次点击。 */
export const splashPreview = shallowRef<{ style: SplashStyle; at: number }>()

export function previewSplash(style: SplashStyle) {
  splashPreview.value = { style, at: Date.now() }
}
