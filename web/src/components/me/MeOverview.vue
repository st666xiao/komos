<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { listBooks } from '../../api/books'
import { finishedSince, listApiKeys, recentLogins } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import FinishedMonths from './FinishedMonths.vue'
import { devices, deviceLabel, keyPurpose } from './details'

const controller = new AbortController()
onUnmounted(() => controller.abort())

const progress = ref<{ finished: number; inProgress: number; thisMonth: number }>()
const keys = ref<Awaited<ReturnType<typeof listApiKeys>>>()
const logins = ref<Awaited<ReturnType<typeof recentLogins>>>()
const errors = ref({ progress: '', keys: '', logins: '' })
const deviceCount = computed(() => keys.value?.filter(key => keyPurpose(key.comment)).length)
const failures = computed(() => logins.value?.filter(event => !event.success).length)

async function completedBooks(signal: AbortSignal) {
  const now = new Date()
  const query = new URLSearchParams({ read_status: 'READ', size: '1', deleted: 'false' })
  const [page, thisMonth] = await Promise.all([
    listBooks(query, signal),
    finishedSince(new Date(now.getFullYear(), now.getMonth(), 1), signal),
  ])
  return { finished: page.totalElements, thisMonth }
}

async function load(section: keyof typeof errors.value) {
  errors.value[section] = ''
  try {
    switch (section) {
      case 'progress': {
        const [completed, active] = await Promise.all([
          completedBooks(controller.signal),
          listBooks(new URLSearchParams({ read_status: 'IN_PROGRESS', size: '1', deleted: 'false' }), controller.signal),
        ])
        progress.value = { ...completed, inProgress: active.totalElements }
        break
      }
      case 'keys': keys.value = await listApiKeys(controller.signal); break
      case 'logins': logins.value = await recentLogins(controller.signal); break
    }
  } catch (cause) {
    if (!controller.signal.aborted) errors.value[section] = describeApiError(cause)
  }
}
void load('progress')
void load('keys')
void load('logins')
</script>

<template>
  <section class="pane">
    <h2>{{ t('meOverview') }}</h2>
    <div class="devs overview">
      <article class="dev">
        <header><h3>{{ t('meProgress') }}</h3></header>
        <dl v-if="progress" class="me-stats">
          <div><dt>{{ t('meReadCount') }}</dt><dd>{{ progress.finished }}</dd></div>
          <div><dt>{{ t('meMonthCount') }}</dt><dd>{{ progress.thisMonth }}</dd></div>
          <div><dt>{{ t('meInProgress') }}</dt><dd>{{ progress.inProgress }}</dd></div>
        </dl>
        <p v-else-if="errors.progress" class="me-error" role="alert">{{ errors.progress }}
          <button type="button" class="btn sm" @click="load('progress')">{{ t('readerRetry') }}</button></p>
        <p v-else class="meta" role="status">{{ t('opening') }}</p>
      </article>
      <article class="dev">
        <header><h3>{{ t('meDevices') }}</h3></header>
        <template v-if="keys">
          <p>{{ t('meDeviceKeyCount', { count: deviceCount ?? 0 }) }}</p>
          <div class="badges">
            <span v-for="device in devices.filter(device => keys?.some(key => keyPurpose(key.comment) === device))"
              :key="device" class="badge ok">{{ t(deviceLabel[device]) }}</span>
          </div>
        </template>
        <p v-else-if="errors.keys" class="me-error" role="alert">{{ errors.keys }}
          <button type="button" class="btn sm" @click="load('keys')">{{ t('readerRetry') }}</button></p>
        <p v-else class="meta" role="status">{{ t('opening') }}</p>
        <div class="acts"><RouterLink :to="{ name: 'me', params: { section: 'devices' } }" class="btn sm">{{ t('meDevices') }}</RouterLink></div>
      </article>
      <article class="dev" :class="{ 'safety-alert': failures }">
        <header><h3>{{ t('meSecurity') }}</h3></header>
        <p v-if="logins">{{ failures ? t('meFailureCount', { count: failures }) : t('meNoFailures') }}</p>
        <p v-else-if="errors.logins" class="me-error" role="alert">{{ errors.logins }}
          <button type="button" class="btn sm" @click="load('logins')">{{ t('readerRetry') }}</button></p>
        <p v-else class="meta" role="status">{{ t('opening') }}</p>
        <div class="acts"><RouterLink :to="{ name: 'me', params: { section: 'logins' } }" class="btn sm">{{ t('meLogins') }}</RouterLink></div>
      </article>
    </div>
    <FinishedMonths />
  </section>
</template>
