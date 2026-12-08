<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref } from 'vue'
import { listKeyUse, createApiKey, type PersonalKey } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { currentUser } from '../../router'
import { deviceComment, deviceLabel, deviceRole, devices, formatDate, keyIdleDays, keyIsStale, keyPurpose, type Device } from './details'
import CopyValue from './CopyValue.vue'
import LocalQr from './LocalQr.vue'
import KoboReset from './KoboReset.vue'

const copy = {
  kobo: { action: 'meConnectKobo', detail: 'meKoboDetail', letter: 'K' },
  koreader: { action: 'meConnectKOReader', detail: 'meKOReaderDetail', letter: 'K' },
  opds: { action: 'meConnectOpds', detail: 'meOpdsDetail', letter: 'M' },
} as const

const keys = ref<(PersonalKey & { lastUsedAt: string | null })[]>()
const active = ref<Device>()
const name = ref('')
const secret = ref('')
const working = ref(false)
const listError = ref('')
const actionError = ref('')
const heading = ref<HTMLElement>()
const controller = new AbortController()
let opener: HTMLElement | undefined

const reset = ref(false)
const resetDone = ref(false)
const deviceKeys = (device: Device) => keys.value?.filter(key => keyPurpose(key.comment) === device) ?? []
const counts = computed(() => Object.fromEntries(devices.map(device => [
  device, keys.value?.filter(key => keyPurpose(key.comment) === device).length,
])))
const origin = window.location.origin
const kobo = computed(() => secret.value ? origin + '/kobo/' + encodeURIComponent(secret.value) + '/' : '')
const koreader = origin + '/koreader'
const opds1 = origin + '/opds/v1.2/catalog'
const opds2 = origin + '/opds/v2/catalog'

function allowed(device: Device) {
  const role = deviceRole[device]
  return !role || currentUser.value?.roles.includes(role)
}

async function load() {
  listError.value = ''
  try {
    keys.value = await listKeyUse(controller.signal)
  } catch (cause) {
    if (!controller.signal.aborted) listError.value = describeApiError(cause)
  }
}
void load()

/** 「Kobo 设备 · 卧室」只留「卧室」。 */
function shortName(comment: string) {
  return comment.split(' · ').slice(1).join(' · ') || comment
}

function clear() {
  secret.value = ''
  active.value = undefined
  name.value = ''
  actionError.value = ''
}

window.addEventListener('pagehide', clear)
onUnmounted(() => {
  controller.abort()
  clear()
  window.removeEventListener('pagehide', clear)
})

async function open(device: Device, event: MouseEvent) {
  if (working.value) return
  clear()
  opener = event.currentTarget as HTMLElement
  active.value = device
  await nextTick()
  heading.value?.focus()
}

function openReset() {
  clear()
  resetDone.value = false
  reset.value = true
}

function close() {
  if (working.value) return
  clear()
  opener?.focus()
}

async function generate() {
  const device = active.value
  if (!device || !allowed(device) || working.value || secret.value) return
  working.value = true
  actionError.value = ''
  try {
    const prefix = t(deviceComment[device])
    const comment = name.value.trim() ? prefix + ' · ' + name.value.trim() : prefix
    const { key, ...details } = await createApiKey(comment)
    if (active.value === device && !controller.signal.aborted) {
      keys.value?.unshift({ ...details, lastUsedAt: null })
      secret.value = key
      await nextTick()
      heading.value?.focus()
    }
  } catch (cause) {
    actionError.value = describeApiError(cause)
  } finally {
    working.value = false
  }
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meDevices') }}</h2>
    <p class="lede">{{ t('meDevicesLead') }}</p>
    <div v-if="listError" class="block">
      <p class="me-error" role="alert">{{ listError }}</p>
      <button type="button" class="btn sm" @click="load">{{ t('readerRetry') }}</button>
    </div>
    <div class="devs">
      <article v-for="device in devices" :key="device" class="dev" :class="{ connected: counts[device] }">
        <header>
          <span class="dev-icon" aria-hidden="true">{{ copy[device].letter }}</span>
          <div><h3>{{ t(deviceLabel[device]) }}</h3>
            <span v-if="counts[device]" class="meta">{{ t('meDeviceKeyCount', { count: counts[device] }) }}</span></div>
        </header>
        <p>{{ t(copy[device].detail) }}</p>
        <dl v-if="counts[device]" class="me-details dev-keys">
          <div v-for="key in deviceKeys(device)" :key="key.id">
            <dt>{{ shortName(key.comment) }}</dt>
            <dd><span v-if="keyIsStale(key)" class="badge warn">{{ t('meUnusedDays', { days: keyIdleDays(key) }) }}</span>{{ key.lastUsedAt ? formatDate(key.lastUsedAt, true) : t('meNeverUsed') }}</dd>
          </div>
        </dl>
        <p v-if="!allowed(device)" class="callout">{{ t('meDevicePermission', { name: t(deviceLabel[device]) }) }}</p>
        <div v-else class="acts">
          <button type="button" class="btn sm" :class="{ primary: active === device }"
            :disabled="working" :aria-expanded="active === device" @click="open(device, $event)">{{ t(copy[device].action) }}</button>
          <button v-if="device === 'kobo' && keys?.length" type="button" class="btn sm ghost" :disabled="working"
            @click="openReset">{{ t('meKoboReset') }}</button>
          <RouterLink v-if="counts[device]" :to="{ name: 'me', params: { section: 'api-keys' } }" class="btn sm ghost">{{ t('meManageKeys') }}</RouterLink>
          <p v-if="device === 'kobo' && resetDone" role="status">{{ t('meKoboResetDone') }}</p>
        </div>
      </article>
    </div>

    <KoboReset v-if="reset && keys" :keys="keys" @close="reset = false" @reset="resetDone = true" />
    <section v-if="active" class="wizard" @keydown.esc="close">
      <header>
        <div><span class="kicker">{{ t('meSetupSteps') }}</span>
          <h3 ref="heading" tabindex="-1">{{ t(copy[active].action) }}</h3></div>
        <button type="button" :aria-label="t('meCloseWizard')" :disabled="working" @click="close">×</button>
      </header>
      <div class="steps" :class="{ ready: secret }">
        <ol>
          <li :class="{ done: secret }">
            <div>
              <b>{{ t(secret ? 'meDeviceGenerated' : 'meDeviceGenerateStep') }}</b>
              <p>{{ t(secret ? 'meOneTimeHint' : 'meDeviceGenerateHint') }}</p>
              <form v-if="!secret" class="device-form" @submit.prevent="generate">
                <label for="device-name">{{ t('meDeviceName') }}</label>
                <input id="device-name" v-model="name" maxlength="100" :placeholder="t(deviceComment[active])" autocomplete="off">
                <button type="submit" class="btn sm primary" :disabled="working">{{ t('meGenerateDeviceKey') }}</button>
              </form>
              <p v-if="actionError" class="me-error" role="alert">{{ actionError }}</p>
            </div>
          </li>
          <template v-if="active === 'kobo'">
            <li><div><b>{{ t('meKoboCable') }}</b><p>{{ t('meKoboOpen') }} <code>.kobo/Kobo/Kobo eReader.conf</code></p></div></li>
            <li><div><b>{{ t('meKoboEdit') }}</b>
              <CopyValue v-if="secret" :value="'api_endpoint=' + kobo" secret />
              <aside class="callout">{{ t('meKoboStore') }}</aside>
            </div></li>
            <li><div><b>{{ t('meKoboSync') }}</b><p>{{ t('meKoboSyncHint') }}</p></div></li>
          </template>
          <template v-else-if="active === 'koreader'">
            <li><div><b>{{ t('meKOReaderSetup') }}</b><CopyValue :value="koreader" /></div></li>
            <li><div><b>{{ t('meKOReaderLogin') }}</b><CopyValue v-if="secret" :value="secret" secret />
              <p class="callout">{{ t('meKOReaderPassword') }}</p></div></li>
            <li><div><b>{{ t('meKOReaderDownload') }}</b><p>{{ t('meKOReaderMatch') }}</p></div></li>
          </template>
          <template v-else>
            <li><div><b>{{ t('meMihonSetup') }}</b><CopyValue :value="origin" /></div></li>
            <li><div><b>{{ t('meOpdsCatalog') }}</b>
              <CopyValue :value="opds2" :label="t('meCopyOpds2')" /><CopyValue :value="opds1" :label="t('meCopyOpds1')" /></div></li>
            <li><div><b>{{ t('meOpdsAuth') }}</b><p>{{ t('meOpdsAuthHint') }}</p>
              <CopyValue v-if="secret" :value="secret" :label="t('meCopyKey')" secret /></div></li>
          </template>
        </ol>
        <div v-if="secret" class="qr-list">
          <LocalQr v-if="active === 'kobo'" :value="kobo" :label="t('meKoboQr')" secret />
          <LocalQr v-else-if="active === 'koreader'" :value="koreader" :label="t('meKOReaderQr')" />
          <template v-else>
            <LocalQr :value="opds2" :label="t('meOpds2Qr')" />
            <LocalQr :value="opds1" :label="t('meOpds1Qr')" />
          </template>
        </div>
      </div>
    </section>
  </section>
</template>
