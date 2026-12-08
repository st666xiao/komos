<script setup lang="ts">
import { t } from '../../i18n'
</script>

<template>
  <article class="find-read fr-panel">
    <h1>{{ t('pageNotFound') }}</h1>
    <div class="fr-section fr-actions">
      <RouterLink class="fr-button primary" :to="{ name: 'home' }">{{ t('returnHome') }}</RouterLink>
    </div>
  </article>
</template>
