<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ApiError, describeApiError } from '../api/client'
import { CLIENT_SETTING, readGlobalClientSettings, settingFlag } from '../api/clientSettings'
import { authorizationUrl, getOAuthProviders, type OAuthProvider } from '../api/oauth'
import { fetchLoginCaptcha, signIn, signOut } from '../api/users'
import ThemeToggle from '../components/layout/ThemeToggle.vue'
import PosterWall from '../components/login/PosterWall.vue'
import { t, translatedError } from '../i18n'
import { classifyLoginError, type LoginErrorDecision } from '../lib/login-captcha'
import { currentUser, loginDestination } from '../router'

const route = useRoute()
const router = useRouter()
const email = ref('')
const password = ref('')
const remember = ref(true)
const busy = ref(false)
const providers = ref<OAuthProvider[]>([])
const providersUnavailable = ref(false)
const hidePasswordLogin = ref(false)
const formError = ref<{ title?: string, hint: string }>()
const errorKind = ref<'credentials' | 'captcha'>()
const captchaRequired = ref(false)
const captchaId = ref('')
const captchaImage = ref('')
const captchaCode = ref('')
const captchaLoading = ref(false)
const captchaInputRef = ref<HTMLInputElement>()
const locked = ref(false)
let lockTimer: ReturnType<typeof setTimeout> | undefined
let alive = true

const showOAuthError = ref(true)
const oauthError = computed(() => showOAuthError.value && typeof route.query.error === 'string'
  ? route.query.error
  : '')
const invalidCredentials = computed(() => errorKind.value === 'credentials')
const invalidCaptcha = computed(() => errorKind.value === 'captcha')

watch(() => route.query.error, () => { showOAuthError.value = true })

onBeforeUnmount(() => {
  alive = false
  if (lockTimer) clearTimeout(lockTimer)
  captchaRequired.value = false
  captchaId.value = ''
  captchaImage.value = ''
  captchaCode.value = ''
})

function clearCredentialError() {
  if (errorKind.value === 'credentials' || !errorKind.value) {
    formError.value = undefined
    errorKind.value = undefined
  }
}

function clearCaptchaError() {
  if (errorKind.value === 'captcha') {
    formError.value = undefined
    errorKind.value = undefined
  }
}

function formatLoginHint(decision: LoginErrorDecision): string {
  if (!decision.hintKey) return ''
  if (decision.hintKey === 'loginLockedHint') {
    return t('loginLockedHint', { seconds: decision.hintParams?.seconds ?? 1 })
  }
  if (decision.hintKey === 'loginLockedNetworkHint') {
    return t('loginLockedNetworkHint', { minutes: decision.hintParams?.minutes ?? 15 })
  }
  return t(decision.hintKey)
}

async function loadCaptcha(focusInput = false) {
  if (captchaLoading.value || locked.value) return
  captchaLoading.value = true
  captchaCode.value = ''
  if (focusInput) {
    await nextTick()
    captchaInputRef.value?.focus()
  }
  try {
    const next = await fetchLoginCaptcha()
    if (!alive) return
    captchaId.value = next.id
    captchaImage.value = next.image
  } catch (error) {
    if (!alive) return
    if (error instanceof ApiError && error.status === 429) {
      const decision = classifyLoginError(error)
      if (decision.titleKey && decision.hintKey) {
        formError.value = {
          title: t(decision.titleKey),
          hint: formatLoginHint(decision),
        }
        errorKind.value = 'captcha'
      }
    } else {
      formError.value = { hint: describeApiError(error) }
    }
  } finally {
    if (alive) captchaLoading.value = false
  }
}

onMounted(async () => {
  const [providerResult, globalResult] = await Promise.allSettled([
    getOAuthProviders(),
    readGlobalClientSettings(),
  ])
  if (!alive) return
  if (providerResult.status === 'fulfilled') providers.value = providerResult.value
  else providersUnavailable.value = true
  if (globalResult.status === 'fulfilled' && providers.value.length > 0) {
    const globals = globalResult.value
    hidePasswordLogin.value = settingFlag(globals, CLIENT_SETTING.oauth2HideLogin) === true
    const autoLogin = settingFlag(globals, CLIENT_SETTING.oauth2AutoLogin) === true
    if (autoLogin && providers.value.length === 1 && !route.query.error && route.query.passwordChanged !== '1') {
      window.location.assign(authorizationUrl(providers.value[0].registrationId))
    }
  }
})

async function submit() {
  if (busy.value || locked.value) return
  formError.value = undefined
  errorKind.value = undefined
  showOAuthError.value = false
  if (!/^[^@\s]+@[^@\s]+$/.test(email.value.trim()) || !password.value) {
    formError.value = { hint: t('loginRequired') }
    return
  }
  const trimmedCode = captchaCode.value.trim()
  if (captchaRequired.value && trimmedCode.length !== 4) {
    formError.value = { title: t('loginCaptchaRequiredTitle'), hint: t('loginCaptchaFillHint') }
    errorKind.value = 'captcha'
    await nextTick()
    captchaInputRef.value?.focus()
    return
  }
  busy.value = true
  let focusCaptchaAfterSubmit = false
  try {
    // The server normally reuses a matching cookie before checking Basic credentials.
    // A deliberate submission of this form must validate the newly entered password.
    await signOut()
    currentUser.value = null
    const captcha = captchaRequired.value && captchaId.value
      ? { id: captchaId.value, code: trimmedCode }
      : undefined
    currentUser.value = await signIn(email.value.trim(), password.value, remember.value, captcha)
    password.value = ''
    captchaRequired.value = false
    captchaId.value = ''
    captchaImage.value = ''
    captchaCode.value = ''
    await router.replace(loginDestination(route.query.redirect))
  } catch (error) {
    if (!alive) return
    if (error instanceof ApiError) {
      const decision = classifyLoginError(error)
      if (decision.lockedSecs) {
        locked.value = true
        captchaRequired.value = false
        captchaId.value = ''
        captchaImage.value = ''
        captchaCode.value = ''
        if (lockTimer) clearTimeout(lockTimer)
        lockTimer = setTimeout(() => { locked.value = false }, decision.lockedSecs * 1000)
        formError.value = {
          title: t('loginLocked'),
          hint: t('loginLockedNetworkHint', { minutes: decision.hintParams?.minutes ?? 15 }),
        }
        return
      }
      if (decision.fallbackDescribe) {
        formError.value = { hint: describeApiError(error) }
        return
      }
      if (decision.titleKey && decision.hintKey) {
        formError.value = { title: t(decision.titleKey), hint: formatLoginHint(decision) }
      }
      errorKind.value = decision.invalidField
      if (decision.showCaptcha) {
        captchaRequired.value = true
      }
      focusCaptchaAfterSubmit = decision.focusCaptcha
      if (decision.refreshCaptcha) {
        await loadCaptcha(false)
      }
    } else {
      formError.value = { hint: describeApiError(error) }
    }
  } finally {
    if (alive) busy.value = false
  }
  if (alive && focusCaptchaAfterSubmit) {
    await nextTick()
    captchaInputRef.value?.focus()
  }
}
</script>

<template>
  <main class="login">
    <PosterWall />
    <span class="brand"><span class="stamp" aria-hidden="true">{{ t('stamp') }}</span>{{ t('brand') }}</span>
    <div class="theme-control"><ThemeToggle /></div>
    <div class="panel-position" :class="{ 'with-oauth': providers.length || oauthError }">
      <form class="panel" novalidate @submit.prevent="submit">
        <h1>{{ t('loginTitle') }}</h1>
        <p class="subtitle">{{ t('loginSubtitle') }}</p>
        <p v-if="route.query.passwordChanged === '1'" class="password-changed" role="status">{{ t('mePasswordChanged') }}</p>
        <template v-if="!hidePasswordLogin || !providers.length">
          <label class="field">
            {{ t('email') }}
            <input v-model="email" type="email" name="email" autocomplete="username" required
              :aria-invalid="invalidCredentials" :disabled="busy || locked" @input="clearCredentialError">
          </label>
          <label class="field">
            {{ t('password') }}
            <input v-model="password" type="password" name="password" autocomplete="current-password" required
              :aria-invalid="invalidCredentials" :disabled="busy || locked" @input="clearCredentialError">
          </label>
          <div v-if="captchaRequired && !locked" class="captcha">
            <label for="login-captcha-code">{{ t('loginCaptchaLabel') }}</label>
            <div class="captcha-row">
              <input id="login-captcha-code" ref="captchaInputRef" v-model="captchaCode"
                autocomplete="off" autocapitalize="characters" autocorrect="off"
                spellcheck="false" maxlength="4" inputmode="text"
                :aria-invalid="invalidCaptcha" :disabled="busy || locked" @input="clearCaptchaError">
              <button type="button" class="captcha-img"
                :aria-label="t('loginCaptchaRefreshAria')"
                :disabled="busy || locked || captchaLoading"
                @click="loadCaptcha(true)">
                <img v-if="captchaImage" :src="captchaImage" alt="" width="156" height="54">
              </button>
            </div>
            <div class="captcha-hint">
              <span>{{ t('loginCaptchaHint') }}</span>
              <button type="button" :disabled="busy || locked || captchaLoading" @click="loadCaptcha(true)">
                {{ t('loginCaptchaRefresh') }}
              </button>
            </div>
          </div>
          <div v-if="formError" class="error" role="alert">
            <b v-if="formError.title">{{ formError.title }}</b>{{ formError.hint }}
          </div>
          <div class="options">
            <label><input v-model="remember" type="checkbox" :disabled="busy || locked">{{ t('remember') }}</label>
            <a href="https://komga.org/docs/faq#i-forgot-my-password" target="_blank" rel="noopener noreferrer">{{ t('forgot') }}</a>
          </div>
          <button class="submit" type="submit" :disabled="busy || locked">{{ busy ? t('loading') : t('loginTitle') }}</button>
        </template>
        <template v-if="providers.length">
          <div v-if="!hidePasswordLogin" class="divider">{{ t('or') }}</div>
          <div class="providers">
            <a v-for="provider in providers" :key="provider.registrationId" :href="authorizationUrl(provider.registrationId)">
              <i aria-hidden="true">{{ provider.registrationId === 'github' ? 'GH' : 'ID' }}</i>
              {{ t('loginWith', { provider: provider.name }) }}
              <span aria-hidden="true">{{ provider.registrationId }}</span>
            </a>
          </div>
        </template>
        <p v-if="providersUnavailable" class="providers-notice">{{ t('providersUnavailable') }}</p>
        <div v-if="oauthError" class="error" role="alert">
          <b>{{ t(oauthError === 'ERR_1026' ? 'githubFailure' : 'oauthFailure') }}</b>
          {{ translatedError(oauthError) ?? t('oauthRetry') }}
        </div>
      </form>
    </div>
  </main>
</template>

<style scoped>
.password-changed { color: var(--ok); margin-top: 8px; }
.login {
  container: login / inline-size;
  position: relative;
  min-height: 100dvh;
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  align-items: center;
  background: var(--paper);
}
.brand { position: absolute; inset: auto auto 2.4dvh 2.4cqw; display: flex; align-items: center; gap: 10px; font: 16px var(--serif); letter-spacing: .12em; }
.theme-control { position: absolute; inset: 16px 18px auto auto; z-index: 1; }
.panel-position { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); justify-items: end; padding: 52px 6cqw; }
.panel {
  width: min(400px, max(340px, 34cqw));
  color: var(--text);
  background: var(--raised);
  border: var(--ink-w-thin) solid var(--ink);
  padding: 28px 28px 24px;
  box-shadow: var(--shadow);
}
h1 { font: 26px var(--serif); letter-spacing: .08em; }
.subtitle { color: var(--dim); font-size: 12px; margin-top: 2px; }
.field { display: grid; gap: 6px; margin-top: 16px; color: var(--dim); font-size: 12px; }
.field input { width: 100%; min-width: 0; height: 42px; padding: 0 12px; border: 1px solid color-mix(in srgb, var(--ink) 45%, transparent); background: transparent; color: var(--text); font-size: 14px; }
.field input[aria-invalid=true] { border-color: var(--hanko); }
.captcha { margin-top: 16px; }
.captcha > label { display: block; color: var(--dim); font-size: 12px; margin-bottom: 6px; }
.captcha-row { display: flex; gap: 10px; align-items: stretch; }
.captcha-row input {
  flex: 1;
  width: 0;
  min-width: 0;
  height: 54px;
  padding: 0 12px;
  border: 1px solid color-mix(in srgb, var(--ink) 45%, transparent);
  background: transparent;
  color: var(--text);
  font: 20px var(--mono);
  letter-spacing: .22em;
  text-transform: uppercase;
  border-radius: 0;
}
.captcha-row input[aria-invalid=true] { border-color: var(--hanko); }
.captcha-img {
  padding: 0;
  position: relative;
  flex: none;
  width: 156px;
  height: 54px;
  border: 1px solid color-mix(in srgb, var(--ink) 45%, transparent);
  background: #f4eedf;
  cursor: pointer;
}
.captcha-img img { display: block; width: 100%; height: 100%; }
.captcha-hint {
  display: flex;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 4px 8px;
  margin-top: 6px;
  font-size: 11px;
  color: var(--dim);
}
.captcha-hint button {
  padding: 0;
  border: 0;
  background: none;
  color: inherit;
  font: inherit;
  text-decoration: underline;
  text-underline-offset: 3px;
  white-space: nowrap;
  cursor: pointer;
}
.options { display: flex; justify-content: space-between; flex-wrap: wrap; gap: 5px 10px; margin-top: 12px; color: var(--dim); font-size: 12px; }
.options label { display: flex; align-items: center; gap: 6px; cursor: pointer; }
.options input { accent-color: var(--hanko); margin: 0; }
.submit { width: 100%; height: 44px; margin-top: 16px; border-radius: var(--btn-radius); background: var(--hanko); color: var(--on-hanko); letter-spacing: .3em; }
.submit:hover:not(:disabled) { filter: brightness(1.08); }
.submit:disabled { opacity: .5; cursor: default; }
.divider { display: flex; align-items: center; gap: 12px; margin: 18px 0 12px; font: 11px var(--mono); color: var(--dim); letter-spacing: .2em; }
.divider::before, .divider::after { content: ''; flex: 1; border-top: 1px solid var(--line); }
.providers { display: grid; gap: 8px; }
.providers a { display: flex; align-items: center; gap: 12px; min-height: 42px; padding: 8px 12px; border: 1px solid color-mix(in srgb, var(--ink) 45%, transparent); border-radius: var(--btn-radius); font-size: 13px; overflow-wrap: anywhere; }
.providers a:hover { border-color: var(--ink); background: var(--raised-2); }
.providers i { display: grid; place-items: center; flex: none; width: 22px; height: 22px; border: 1px solid currentColor; font: 11px var(--mono); }
.providers span { margin-inline-start: auto; font: 10px var(--mono); color: var(--dim); max-width: 25%; }
.providers-notice, .error { margin-top: 14px; font-size: 12px; }
.providers-notice { color: var(--dim); }
.error { padding: 10px 12px; border-inline-start: 3px solid var(--hanko); background: color-mix(in srgb, var(--hanko) 10%, transparent); line-height: 1.7; }
.error b { display: block; color: var(--error-text); font-size: 13px; }
@container login (max-width: 700px) {
  .brand { display: none; }
  .panel-position { min-height: 100dvh; justify-items: stretch; align-content: end; padding: clamp(84px, 25dvh, 245px) 5cqw max(3dvh, env(safe-area-inset-bottom)); }
  .panel { width: 100%; padding: 20px; }
  h1 { font-size: 21px; }
  @media (max-height: 720px) {
    .panel-position.with-oauth { padding-block-start: 54px; }
    .with-oauth .panel { padding-block: 16px; }
  }
}
</style>
