<script setup lang="ts">
// Komos logo。几何来自 brandPaths.ts（assets/brand/build.py 生成），颜色按 data-theme 切换。
// 高度由外面的 CSS 定，宽度跟着 viewBox 比例走。
import { computed, useId } from 'vue'
import { CURL, CURL_SHADOW, LOCKUP_WIDTH, LOCKUP_WORD_TRANSFORM, PAGE, TONE, WORD } from './brandPaths'

const props = withDefaults(defineProps<{
  /** lockup：图形标 + KOMOS；mark：只有图形标；mono：单色图形标（currentColor），给水印用 */
  variant?: 'lockup' | 'mark' | 'mono'
  /** 翻角上画网点。小于 40px 时网点看不见，默认不画 */
  tone?: boolean
  /** 纯装饰时设 true，读屏跳过 */
  decorative?: boolean
}>(), { variant: 'lockup', tone: false, decorative: false })

const uid = useId().replace(/[^\w-]/g, '')
const tileId = `bl-tile-${uid}`
const curlId = `bl-curl-${uid}`
const gapId = `bl-gap-${uid}`
const viewBox = computed(() => props.variant === 'lockup' ? `0 0 ${LOCKUP_WIDTH} 64` : '0 0 64 64')
</script>

<template>
  <svg class="brand-logo" :viewBox="viewBox" xmlns="http://www.w3.org/2000/svg"
    :role="decorative ? undefined : 'img'" :aria-hidden="decorative ? 'true' : undefined"
    :aria-label="decorative ? undefined : 'Komos'">
    <defs>
      <clipPath :id="tileId"><rect x="4" y="4" width="56" height="56" rx="10" /></clipPath>
      <clipPath v-if="tone && variant !== 'mono'" :id="curlId"><path :d="CURL" /></clipPath>
      <mask v-if="variant === 'mono'" :id="gapId" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">
        <rect width="64" height="64" fill="#fff" />
        <path :d="CURL" fill="none" stroke="#000" stroke-width="3" stroke-linejoin="round" />
      </mask>
    </defs>
    <g v-if="variant === 'mono'" :clip-path="`url(#${tileId})`" fill="currentColor">
      <path :d="PAGE" :mask="`url(#${gapId})`" />
      <path :d="CURL" :mask="`url(#${gapId})`" />
    </g>
    <template v-else>
      <rect class="bl-under" x="4" y="4" width="56" height="56" rx="10" />
      <g :clip-path="`url(#${tileId})`">
        <path class="bl-page" :d="PAGE" />
        <path class="bl-shadow" :d="CURL_SHADOW" />
        <path class="bl-red" :d="CURL" />
        <g v-if="tone" class="bl-tone" :clip-path="`url(#${curlId})`">
          <circle v-for="([cx, cy, r], i) in TONE" :key="i" :cx="cx" :cy="cy" :r="r" />
        </g>
      </g>
    </template>
    <path v-if="variant === 'lockup'" :d="WORD" :transform="LOCKUP_WORD_TRANSFORM" fill="currentColor" />
  </svg>
</template>

<style>
/* 不用 scoped：要按 html[data-theme] 切颜色。选择器都挂在 .brand-logo 下，不会影响别处。 */
.brand-logo { display: block; width: auto; height: 100%; flex: none; overflow: visible; }
.brand-logo path, .brand-logo rect, .brand-logo circle { stroke: none; }
.brand-logo .bl-under { fill: #fbf7ee; }
.brand-logo .bl-page { fill: #1c1c1c; }
.brand-logo .bl-red { fill: #d9382c; }
.brand-logo .bl-tone { fill: #a82319; }
.brand-logo .bl-shadow { fill: #000; fill-opacity: .28; }
[data-theme='ink'] .brand-logo .bl-under { fill: #241f19; }
[data-theme='ink'] .brand-logo .bl-page { fill: #e8e0cd; }
[data-theme='ink'] .brand-logo .bl-red { fill: #e04536; }
[data-theme='ink'] .brand-logo .bl-tone { fill: #b0261b; }
[data-theme='ink'] .brand-logo .bl-shadow { fill: #5a4c3c; fill-opacity: .35; }
</style>
