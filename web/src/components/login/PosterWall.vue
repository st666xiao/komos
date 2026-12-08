<script setup lang="ts">
import { defineAsyncComponent } from 'vue'

const LoginStage = defineAsyncComponent(() => import('../splash/LoginStage.vue'))
</script>

<template>
  <LoginStage />
</template>
