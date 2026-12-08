<script setup lang="ts">
import { computed, onUnmounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { changePassword } from '../../api/me'
import { listLibraries, type Library } from '../../api/libraries'
import { getOAuthProviders, type OAuthProvider } from '../../api/oauth'
import { describeApiError } from '../../api/client'
import { currentUser } from '../../router'
import { t } from '../../i18n'

const router = useRouter()
const libraries = ref<Library[]>()
const providers = ref<OAuthProvider[]>()
const oldPassword = ref('')
const newPassword = ref('')
const confirmation = ref('')
const working = ref(false)
const error = ref('')
const libraryError = ref('')
const providerError = ref('')
const controller = new AbortController()
const strength = computed(() => [6, 9, 12, 16].filter(length => newPassword.value.length >= length).length)
const visibleLibraries = computed(() => libraries.value?.filter(library =>
  currentUser.value?.sharedAllLibraries || currentUser.value?.roles.includes('ADMIN')
  || currentUser.value?.sharedLibrariesIds.includes(library.id)))

onUnmounted(() => {
  controller.abort()
  oldPassword.value = newPassword.value = confirmation.value = ''
})

async function loadLibraries() {
  libraryError.value = ''
  try {
    libraries.value = await listLibraries(controller.signal)
  } catch (cause) {
    if (!controller.signal.aborted) libraryError.value = describeApiError(cause)
  }
}
async function loadProviders() {
  providerError.value = ''
  try {
    providers.value = await getOAuthProviders(controller.signal)
  } catch (cause) {
    if (!controller.signal.aborted) providerError.value = describeApiError(cause)
  }
}
void loadLibraries()
void loadProviders()

async function submit() {
  if (working.value) return
  if (newPassword.value !== confirmation.value) {
    error.value = t('mePasswordMismatch')
    return
  }
  working.value = true
  error.value = ''
  try {
    await changePassword(oldPassword.value, newPassword.value)
    oldPassword.value = newPassword.value = confirmation.value = ''
    const redirect = router.resolve({ name: 'me', params: { section: 'account' } }).fullPath
    currentUser.value = null
    await router.replace({ name: 'login', query: { redirect, passwordChanged: '1' } })
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    working.value = false
  }
}
</script>

<template>
  <section class="pane">
    <h2>{{ t('meAccount') }}</h2>
    <p class="lede">{{ t('meAccountLead') }}</p>
    <div class="block">
      <div class="block-head"><h3>{{ t('meChangePassword') }}</h3></div>
      <form class="me-form" @submit.prevent="submit">
        <label for="current-password">{{ t('meCurrentPassword') }}</label>
        <input id="current-password" v-model="oldPassword" type="password" autocomplete="current-password" required :disabled="working">
        <label for="new-password">{{ t('meNewPassword') }}</label>
        <input id="new-password" v-model="newPassword" type="password" autocomplete="new-password" required
          minlength="6" aria-describedby="password-length" :disabled="working">
        <div v-if="newPassword" class="strength" aria-hidden="true"><i v-for="bar in 4" :key="bar" :class="{ on: strength >= bar }" /></div>
        <p id="password-length" class="hint">{{ t('mePasswordLength') }}</p>
        <label for="confirm-password">{{ t('meConfirmPassword') }}</label>
        <input id="confirm-password" v-model="confirmation" type="password" autocomplete="new-password" required :disabled="working">
        <p v-if="error" class="me-error hint" role="alert">{{ error }}</p>
        <div class="row-act"><button type="submit" class="btn primary" :disabled="working">{{ t('meChangePassword') }}</button></div>
      </form>
    </div>
    <div class="block">
      <div class="block-head"><h3>{{ t('meLoginMethods') }}</h3></div>
      <dl class="me-details">
        <div><dt>{{ t('meAccountEmail') }}</dt><dd>{{ currentUser?.email }}</dd></div>
        <div v-for="provider in providers" :key="provider.registrationId"><dt>{{ provider.name }}</dt><dd>{{ t('meOAuthConfigured') }}</dd></div>
      </dl>
      <p v-if="providerError" class="me-error" role="alert">{{ providerError }}
        <button type="button" class="btn sm" @click="loadProviders">{{ t('readerRetry') }}</button></p>
      <p v-if="providers?.length" class="meta">{{ t('meOAuthPassword') }}</p>
    </div>
    <div class="block">
      <div class="block-head"><h3>{{ t('meLibraries') }}</h3></div>
      <p v-if="libraryError" class="me-error" role="alert">{{ libraryError }}
        <button type="button" class="btn sm" @click="loadLibraries">{{ t('readerRetry') }}</button></p>
      <p v-else-if="!visibleLibraries" class="meta" role="status">{{ t('opening') }}</p>
      <ul v-else-if="visibleLibraries.length" class="library-tags">
        <li v-for="library in visibleLibraries" :key="library.id">
          <RouterLink :to="{ name: 'library', params: { id: library.id } }" class="badge">{{ library.name }}</RouterLink>
        </li>
      </ul>
      <p v-else class="meta">{{ t('meNoLibraries') }}</p>
    </div>
  </section>
</template>
