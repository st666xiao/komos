<script setup lang="ts">
import { RouterLink } from 'vue-router'
import type { ReadList } from '../../api/readlists'
import { t } from '../../i18n'

defineProps<{ containing: ReadList[] }>()
</script>

<template>
  <section v-if="containing.length">
    <header class="fr-section-head"><h2>{{ t('containingLists') }}</h2></header>
    <div class="fr-tags"><RouterLink v-for="list in containing" :key="list.id" class="fr-button"
      :to="{ name: 'readlist', params: { id: list.id } }">{{ list.name }}</RouterLink></div>
  </section>
</template>
