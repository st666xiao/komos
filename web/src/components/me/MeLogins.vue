<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { logoutOtherDevices, recentLogins, type LoginEvent } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { formatDate, loginMethod } from './details'

const props = defineProps<{ participant?: { id: string; email: string } }>()

const methods = {
  password: 'meLoginPassword', remember: 'meLoginRemember', key: 'meKeys', oauth: 'meLoginOAuth', other: 'meLoginOther',
} as const
const filters = { all: 'meLoginAll', failed: 'meLoginFailed', ...methods } as const
const filter = ref<keyof typeof filters>('all')
const events = ref<LoginEvent[]>()
const error = ref('')
const visible = ref(20)
const controller = new AbortController()
onUnmounted(() => controller.abort())
watch(filter, () => { visible.value = 20 })

const failures = computed(() => events.value?.filter(event => !event.success) ?? [])
const filtered = computed(() => events.value?.filter(event => filter.value === 'all'
  || (filter.value === 'failed' ? !event.success : loginMethod(event.source) === filter.value)) ?? [])

const ending = ref(false)
const ended = ref(false)
const endError = ref('')
const asking = ref(false)
const opener = ref<HTMLButtonElement>()
const refuse = ref<HTMLButtonElement>()

async function ask() {
  ended.value = false
  asking.value = true
  await nextTick()
  refuse.value?.focus()
}

async function cancel() {
  asking.value = false
  await nextTick()
  opener.value?.focus()
}

async function endOthers() {
  if (ending.value) return
  ending.value = true
  ended.value = false
  endError.value = ''
  try {
    await logoutOtherDevices()
    ended.value = true
  } catch (cause) { endError.value = describeApiError(cause) }
  finally {
    ending.value = false
    asking.value = false
  }
}

async function load() {
  error.value = ''
  try {
    events.value = await recentLogins(controller.signal, props.participant)
  } catch (cause) {
    if (!controller.signal.aborted) error.value = describeApiError(cause)
  }
}
void load()
</script>

<template>
  <section class="pane">
    <h2>{{ t('meLogins') }}</h2>
    <p class="lede">{{ t('meLoginsLead') }}</p>
    <div v-if="failures.length" class="me-alert" role="alert">
      <span class="notice-stamp" aria-hidden="true">{{ t('meStamp') }}</span>
      <div><b>{{ t('meFailureCount', { count: failures.length }) }}</b>
        <p>{{ t('meLatestFailure', { date: formatDate(failures[0].dateTime, true), ip: failures[0].ip ?? '—' }) }}</p></div>
    </div>
    <div v-if="!participant" class="block">
      <div class="g5-row out-row">
        <div><b>{{ t('meEndOthers') }}</b><p>{{ t('meEndOthersHint') }}</p></div>
        <div v-if="!asking && !endError" class="g5-ctl"><button ref="opener" type="button" class="btn danger" @click="ask">{{ t('meEndOthers') }}</button></div>
      </div>
      <div v-if="asking" class="ed-confirm" role="group" :aria-label="t('meEndOthersConfirm')">
        <span>{{ t('meEndOthersConfirm') }}</span>
        <span class="ed-confirm-actions">
          <button ref="refuse" type="button" class="btn sm ghost" :disabled="ending" @click="cancel">{{ t('cancel') }}</button>
          <button type="button" class="btn sm danger" :disabled="ending" @click="endOthers">{{ t('meEndOthersYes') }}</button>
        </span>
      </div>
      <p v-if="ended" class="g5-status" role="status">{{ t('meOthersEnded') }}</p>
      <p v-if="endError" class="me-error" role="alert">{{ t('meEndOthersFailed') }} {{ endError }}
        <button type="button" class="btn sm" :disabled="ending" @click="endOthers">{{ t('readerRetry') }}</button></p>
    </div>
    <div class="block">
      <div v-if="error">
        <p class="me-error" role="alert">{{ error }}</p>
        <button type="button" class="btn sm" @click="load">{{ t('readerRetry') }}</button>
      </div>
      <p v-else-if="!events" class="meta" role="status">{{ t('opening') }}</p>
      <template v-else>
        <div class="filters" :aria-label="t('meFilterMethod')" role="group">
          <button v-for="(label, value) in filters" :key="value" type="button" class="chip"
            :aria-pressed="filter === value" @click="filter = value">{{ t(label) }}</button>
        </div>
        <p v-if="!filtered.length" class="meta">{{ t('meNoLogins') }}</p>
        <table v-else class="tbl">
          <thead><tr>
            <th scope="col">{{ t('meTime') }}</th><th scope="col">{{ t('meLoginMethod') }}</th>
            <th scope="col" class="hide-s">{{ t('meLoginDevice') }}</th><th scope="col" class="hide-s">{{ t('meLoginAddress') }}</th>
            <th scope="col" class="r">{{ t('meLoginResult') }}</th>
          </tr></thead>
          <tbody>
            <tr v-for="(event, index) in filtered.slice(0, visible)" :key="index" :class="{ failed: !event.success }">
              <td>{{ formatDate(event.dateTime, true) }}<span class="meta mobile-only">{{ event.ip }}</span></td>
              <td>{{ t(methods[loginMethod(event.source)]) }}
                <span v-if="event.apiKeyComment" class="meta">{{ event.apiKeyComment }}</span>
                <span v-if="loginMethod(event.source) === 'oauth'" class="meta">{{ event.source?.slice('OAuth2:'.length) }}</span></td>
              <td class="hide-s meta user-agent" :title="event.userAgent ?? undefined">{{ event.userAgent ?? '—' }}</td>
              <td class="hide-s meta">{{ event.ip ?? '—' }}</td>
              <td class="r"><span class="badge" :class="event.success ? 'ok' : 'bad'">{{ t(event.success ? 'meSuccess' : 'meFailure') }}</span></td>
            </tr>
          </tbody>
        </table>
        <button v-if="filtered.length > visible" type="button" class="btn sm more" @click="visible += 20">{{ t('meMore') }}</button>
      </template>
    </div>
  </section>
</template>
