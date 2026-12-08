<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { countLibraryBooks } from '../api/books'
import { claim } from '../api/claim'
import { describeApiError } from '../api/client'
import { createLibrary, type Library } from '../api/libraries'
import { subscribeEvents } from '../api/sse'
import { signIn } from '../api/users'
import ThemeToggle from '../components/layout/ThemeToggle.vue'
import FolderPicker from '../components/setup/FolderPicker.vue'
import { t } from '../i18n'
import { currentUser } from '../router'

const steps = [
  { title: 'accountTitle', subtitle: 'accountSubtitle' },
  { title: 'libraryTitle', subtitle: 'librarySubtitle' },
  { title: 'scanStep', subtitle: 'scanSubtitle' },
] as const

const router = useRouter()
const step = ref(1)
const busy = ref(false)
const error = ref('')
const email = ref('')
const password = ref('')
const confirmation = ref('')
const accountCreated = ref(false)
const strength = computed(() => [1, 8, 12, 16].filter(length => password.value.length >= length).length)
const name = ref('')
const folder = ref('')
const library = ref<Library>()
const found = ref(0)
const reconnecting = ref(false)
const queueIdle = ref(false)
let active = true
let stopEvents: (() => void) | undefined
let countDirty = false
let counting = false

function changeStep(next: number) {
  error.value = ''
  step.value = next
}

function goHome() {
  void router.replace({ name: 'home' })
}

function startEvents() {
  if (stopEvents) return
  stopEvents = subscribeEvents({
    BookAdded: event => {
      if (event.libraryId === library.value?.id) void refreshCount()
    },
    BookDeleted: event => {
      if (event.libraryId === library.value?.id) void refreshCount()
    },
    TaskQueueStatus: event => {
      if (!library.value) return
      queueIdle.value = !event.countByType.ScanLibrary
      void refreshCount()
    },
  }, state => {
    reconnecting.value = state === 'reconnecting'
    if (state === 'open' || library.value) void refreshCount()
  })
}

async function refreshCount() {
  countDirty = true
  if (counting) return
  counting = true
  try {
    while (countDirty && library.value) {
      countDirty = false
      const id = library.value.id
      const count = await countLibraryBooks(id)
      if (id === library.value?.id) {
        found.value = count
        error.value = ''
      }
    }
  } catch (cause) {
    if (step.value === 3) error.value = describeApiError(cause)
  } finally {
    counting = false
  }
}

async function createAccount() {
  if (busy.value) return
  if (currentUser.value && accountCreated.value) {
    changeStep(2)
    return
  }

  const address = email.value.trim()
  if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(address)) {
    error.value = t('emailInvalid')
    return
  }
  const secret = password.value
  if (!secret.trim()) {
    error.value = t('passwordBlank')
    return
  }
  if (secret !== confirmation.value) {
    error.value = t('passwordMismatch')
    return
  }
  // Claim uses HTTP header values, which the server decodes as visible ASCII.
  if (!/^[\x20-\x7e]+$/.test(address + secret) || secret.trim() !== secret) {
    error.value = t('claimHeaderInvalid')
    return
  }

  busy.value = true
  error.value = ''
  try {
    await claim(address, secret)
    accountCreated.value = true
    email.value = address
    const user = await signIn(address, secret, false)
    if (!active) return
    currentUser.value = user
    startEvents()
    changeStep(2)
  } catch (cause) {
    error.value = accountCreated.value ? t('claimLogin') : describeApiError(cause)
  } finally {
    busy.value = false
    if (accountCreated.value) {
      password.value = ''
      confirmation.value = ''
    }
  }
}

async function addLibrary() {
  if (busy.value) return
  if (!name.value.trim() || !folder.value.trim()) {
    error.value = t('libraryInvalid')
    return
  }
  busy.value = true
  error.value = ''
  try {
    library.value = await createLibrary(name.value.trim(), folder.value.trim())
    queueIdle.value = false
    found.value = 0
    changeStep(3)
    void refreshCount()
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

function addAnother() {
  name.value = ''
  folder.value = ''
  library.value = undefined
  changeStep(2)
}

onUnmounted(() => {
  active = false
  stopEvents?.()
  library.value = undefined
})
</script>

<template>
  <main class="setup">
    <div class="theme-control"><ThemeToggle /></div>
    <div class="columns">
      <aside class="intro">
        <div class="brand"><span class="stamp" aria-hidden="true">{{ t('stamp') }}</span>{{ t('brand') }}</div>
        <h1>{{ t('firstOpen') }}</h1>
        <p>{{ t('firstExplanation') }}</p>
        <ol class="progress">
          <li v-for="(item, index) in steps" :key="item.title"
            :class="{ now: index + 1 === step, done: index + 1 < step }"
            :aria-current="index + 1 === step ? 'step' : undefined">
            <i aria-hidden="true">{{ index + 1 < step ? '✓' : index + 1 }}</i>
            <span>{{ t(item.title) }}<small>{{ t(item.subtitle) }}</small></span>
          </li>
        </ol>
        <span class="watermark" aria-hidden="true">{{ t('stamp') }}</span>
      </aside>

      <section class="form-area">
        <form v-if="step === 1" novalidate @submit.prevent="createAccount">
          <span class="kicker">{{ t('setupStep', { step }) }}</span>
          <h2>{{ t('accountTitle') }}</h2>
          <p class="step-description">{{ t('accountExplanation') }}</p>
          <label class="field">
            {{ t('claimEmail') }}
            <input v-model="email" type="email" autocomplete="username" required :disabled="busy || accountCreated">
          </label>
          <template v-if="!accountCreated">
            <div class="field">
              <label for="setup-password">{{ t('password') }}</label>
              <input id="setup-password" v-model="password" type="password" autocomplete="new-password"
                required :disabled="busy" aria-describedby="strength-hint">
              <div class="strength" aria-hidden="true">
                <i v-for="level in 4" :key="level" :class="{ filled: strength >= level }"></i>
              </div>
              <span id="strength-hint" class="meta">{{ t('passwordHint') }}</span>
            </div>
            <label class="field">
              {{ t('passwordAgain') }}
              <input v-model="confirmation" type="password" autocomplete="new-password" required :disabled="busy">
            </label>
          </template>
          <p v-else-if="currentUser" class="step-description">{{ t('accountCreated') }}</p>
          <div class="card">
            <b>{{ t('importTitle') }}</b>
            <p>{{ t('importExplanation') }}</p>
            <code>{{ t('importCommand') }}</code>
          </div>
          <p v-if="error" role="alert" class="error">{{ error }}</p>
          <div class="actions">
            <RouterLink v-if="accountCreated && !currentUser" class="button primary" :to="{ name: 'login' }">{{ t('loginTitle') }}</RouterLink>
            <button v-else type="submit" class="button primary" :disabled="busy">
              {{ busy ? t('loading') : t('next') }} <span v-if="!busy" aria-hidden="true">→</span>
            </button>
          </div>
        </form>

        <form v-else-if="step === 2" novalidate @submit.prevent="addLibrary">
          <span class="kicker">{{ t('setupStep', { step }) }}</span>
          <h2>{{ t('libraryTitle') }}</h2>
          <p class="step-description">{{ t('libraryExplanation') }}</p>
          <label class="field">
            {{ t('libraryName') }}
            <input v-model="name" required :disabled="busy">
          </label>
          <FolderPicker v-model="folder" class="folder-picker" :disabled="busy" />
          <div class="card">
            <b>{{ t('libraryDefaults') }}</b>
            <p>{{ t('libraryDefaultsDetail') }}</p>
          </div>
          <p v-if="error" role="alert" class="error">{{ error }}</p>
          <div class="actions">
            <button type="button" class="button ghost" :disabled="busy" @click="changeStep(1)">
              <span aria-hidden="true">←</span>{{ t('previous') }}
            </button>
            <button type="submit" class="button primary" :disabled="busy">
              {{ busy ? t('loading') : t('librarySave') }} <span v-if="!busy" aria-hidden="true">→</span>
            </button>
            <button type="button" class="skip meta" :disabled="busy" @click="goHome">{{ t('skip') }}</button>
          </div>
        </form>

        <div v-else-if="library">
          <div class="finished">
            <span class="stamp" aria-hidden="true">{{ t('successStamp') }}</span>
            <h2>{{ t(queueIdle ? 'scanQueued' : 'scanStart') }}</h2>
            <p class="step-description" role="status">{{ t('scanCount', { library: library.name, count: found }) }}</p>
          </div>
          <div class="scanbar" :class="{ idle: queueIdle, reconnecting }" aria-hidden="true"><i></i></div>
          <p v-if="reconnecting" class="step-description">{{ t('scanReconnect') }}</p>
          <p v-if="error" role="alert" class="error">{{ error }}</p>
          <div class="card">
            <b>{{ t('scanDuringTitle') }}</b>
            <p>{{ t('scanDuringHint') }}</p>
          </div>
          <div class="actions">
            <button type="button" class="button primary" @click="goHome">{{ t('enter') }} <span aria-hidden="true">→</span></button>
            <button type="button" class="button ghost" @click="addAnother">{{ t('anotherLibrary') }}</button>
          </div>
        </div>
      </section>
    </div>
  </main>
</template>

<style scoped>
.setup { container: setup / inline-size; position: relative; min-height: 100dvh; background: var(--paper); }
.theme-control { position: absolute; z-index: 1; right: 18px; top: 16px; }
.columns { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 560px); min-height: 100dvh; }
.intro {
  display: flex;
  flex-direction: column;
  position: relative;
  padding: 7dvh 5cqw;
  border-inline-end: 1px solid var(--line);
  overflow: hidden;
}
.intro > :not(.watermark) { position: relative; z-index: 1; }
.brand { display: flex; align-items: center; gap: 10px; font: 16px var(--serif); letter-spacing: .12em; }
h1 { font: clamp(30px, 4.4cqw, 64px)/1.1 var(--serif); letter-spacing: .12em; margin-top: 18px; }
.intro p { margin-top: 14px; max-width: 44ch; color: var(--dim); }
.watermark { position: absolute; right: -2cqw; bottom: -6dvh; font: 44dvh/1 var(--serif); color: color-mix(in srgb, var(--ink) 4%, transparent); user-select: none; }
.progress { display: flex; flex-direction: column; margin-top: auto; padding: 32px 0 0; }
.progress li { display: grid; grid-template-columns: 34px minmax(0, 1fr); align-items: center; gap: 12px; padding: 12px 0; border-top: 1px solid var(--line); color: var(--dim); }
.progress li.now { color: var(--text); }
.progress i { display: grid; place-items: center; width: 28px; height: 28px; border: 2px solid currentColor; font: 13px var(--serif); }
.progress .now i { color: var(--hanko); }
.progress .done i { border-color: var(--ink); color: var(--paper); background: var(--ink); }
.progress small { display: block; font-size: 12px; color: var(--dim); }
.form-area { min-width: 0; padding: max(58px, 7dvh) 44px 7dvh; }
h2 { font: 24px var(--serif); letter-spacing: .06em; }
.step-description { margin-top: 4px; color: var(--dim); font-size: 13px; overflow-wrap: anywhere; }
.field { display: grid; gap: 6px; margin-top: 16px; font-size: 12px; color: var(--dim); }
.field input { width: 100%; min-width: 0; height: 42px; background: var(--raised); border: 1px solid var(--line); padding: 0 12px; font-size: 14px; color: var(--text); }
.folder-picker { margin-top: 16px; }
.strength { display: flex; gap: 4px; }
.strength i { flex: 1; height: 4px; background: var(--line); }
.strength .filled { background: var(--ok); }
.card { border: 1px solid var(--line); padding: 14px 16px; margin-top: 16px; background: var(--raised); }
.card p { margin-top: 4px; font-size: 12px; color: var(--dim); }
.card code { display: block; padding: 8px 10px; margin-top: 8px; background: var(--paper); border: 1px solid var(--line); font: 12px/1.5 var(--mono); overflow-wrap: anywhere; }
.actions { display: flex; flex-wrap: wrap; gap: 10px; align-items: center; margin-top: 22px; }
.button { display: inline-flex; align-items: center; gap: 8px; padding: 7px 16px; min-height: 42px; border: var(--btn-w) solid var(--ink); border-radius: var(--btn-radius); }
.primary { border-color: var(--hanko); background: var(--hanko); color: var(--on-hanko); }
.primary:hover:not(:disabled) { filter: brightness(1.08); }
.ghost { border-color: var(--line); }
.ghost:hover { background: var(--raised); }
.skip { min-height: 42px; margin-inline-start: auto; }
.skip:hover { text-decoration: underline; }
.error { margin-top: 12px; color: var(--error-text); }
.finished { display: grid; place-items: center; text-align: center; padding: 30px 0; }
.finished .stamp { width: 76px; height: 76px; font-size: 40px; }
.finished h2 { font-size: 28px; margin-top: 20px; }
.scanbar { position: relative; overflow: hidden; height: 6px; margin-top: 16px; background: var(--line); }
.scanbar i { display: block; width: 22%; height: 100%; background: var(--hanko); animation: scan 2s infinite var(--snap); }
.scanbar.idle i { display: none; }
.scanbar.reconnecting i { animation-play-state: paused; }
@keyframes scan { from { translate: -100%; } to { translate: 465%; } }
@media (prefers-reduced-motion: reduce) { .scanbar i { animation: none; } }
@container setup (max-width: 700px) {
  .columns { grid-template-columns: minmax(0, 1fr); }
  .intro { display: none; }
  .form-area { padding: 52px 20px 20px; }
  .actions { gap: 8px; }
  .button { padding-inline: 12px; }
  .skip { padding-inline: 2px; }
  @media (max-height: 720px) {
    .field, .folder-picker { margin-top: 12px; }
    .card { margin-top: 12px; padding: 10px 12px; }
    .actions { margin-top: 14px; }
  }
}

[data-density="tight"] .button { min-height: 36px; }
[data-density="loose"] .button { min-height: 44px; }
@media (pointer: coarse) {
  [data-density="tight"] .button,
  [data-density="loose"] .button { min-height: 44px; }
}
</style>
