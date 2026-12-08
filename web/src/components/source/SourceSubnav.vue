<script setup lang="ts">
import { useRoute } from 'vue-router'
import { sources } from '../../api/plugins'
import { t } from '../../i18n'
import { currentUser } from '../../router'

const route = useRoute()
</script>

<template>
  <nav class="source-subnav" :aria-label="t('sourceNavigation')">
    <div>
      <RouterLink v-for="source in sources" :key="source.id" :to="{ name: 'source-browse', params: { id: source.id } }"
        :aria-current="route.params.id === source.id ? 'page' : undefined">{{ source.name }}</RouterLink>
    </div>
    <RouterLink v-if="currentUser?.roles.includes('ADMIN')" class="source-saves-link" :to="{ name: 'source-saves' }"
      :aria-current="route.name === 'source-saves' ? 'page' : undefined">{{ t('sourceSaves') }}</RouterLink>
  </nav>
</template>
