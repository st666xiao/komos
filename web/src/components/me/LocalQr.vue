<script setup lang="ts">
import { ref, watchEffect } from 'vue'
import qrcode from 'qrcode-generator'
import { t } from '../../i18n'

const props = defineProps<{ value: string; label: string; secret?: boolean }>()
const canvas = ref<HTMLCanvasElement>()
const failed = ref(false)

watchEffect(() => {
  if (!canvas.value) return
  try {
    const qr = qrcode(0, 'M')
    qr.addData(props.value)
    qr.make()
    const size = qr.getModuleCount()
    const border = 4
    const scale = 4
    const width = (size + 2 * border) * scale
    canvas.value.width = canvas.value.height = width
    const ctx = canvas.value.getContext('2d')
    if (!ctx) throw new Error('Canvas unavailable')
    ctx.fillStyle = '#fff'
    ctx.fillRect(0, 0, width, width)
    ctx.fillStyle = '#000'
    for (let row = 0; row < size; row++) {
      for (let col = 0; col < size; col++) {
        if (qr.isDark(row, col)) ctx.fillRect((col + border) * scale, (row + border) * scale, scale, scale)
      }
    }
    failed.value = false
  } catch {
    failed.value = true
  }
}, { flush: 'post' })
</script>

<template>
  <figure class="qr">
    <canvas ref="canvas" v-show="!failed" role="img" :aria-label="label" :data-secret="secret ? '' : undefined" />
    <figcaption>{{ failed ? t('meQrFailed') : label }}</figcaption>
  </figure>
</template>
