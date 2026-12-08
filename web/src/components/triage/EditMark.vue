<script setup lang="ts">
defineProps<{ label: string; disabled?: boolean; restore?: boolean }>()
</script>

<template>
  <button type="button" :aria-label="label" :title="label" :disabled="disabled" :class="{ restore }">
    <span aria-hidden="true">{{ restore ? '↺' : '×' }}</span>
  </button>
</template>

<style scoped>
button { position: absolute; inset: 0 auto auto 0; z-index: 2; width: 44px; height: 44px; display: grid; place-items: start; }
span { display: grid; place-items: center; width: 30px; height: 30px; border: 2px solid var(--on-hanko); border-radius: 50%; background: var(--hanko); color: var(--on-hanko); font-size: 20px; line-height: 1; box-shadow: var(--shadow-sm); transform: translate(-5px, -5px); }
.restore span { background: var(--ink); color: var(--paper); border-color: var(--paper); }
button:disabled { opacity: .65; }
</style>
