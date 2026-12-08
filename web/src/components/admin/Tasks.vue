<script setup lang="ts">
import { t } from '../../i18n'
import Queue from './Queue.vue'
</script>

<template>
  <header class="admin-heading"><div><h1>{{ t('adminTasks') }}</h1><p>{{ t('adminTasksLead') }}</p></div></header>
  <section class="admin-block"><Queue /></section>
</template>
