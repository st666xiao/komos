<script setup lang="ts">
import { computed, inject, onUnmounted, ref } from 'vue'
import { adminUsers, setUserDisabled, type ManagedUser } from '../../api/admin'
import { describeApiError } from '../../api/client'
import { currentUser } from '../../router'
import { t } from '../../i18n'
import { adminContext } from './context'
import UserEditor from './UserEditor.vue'

const { libraries } = inject(adminContext)!
const users = ref<ManagedUser[]>()
const editor = ref<ManagedUser | 'new'>()
const changedDisabled = ref<Record<string, boolean>>({})
const togglingId = ref<string>()
const message = ref('')
const error = ref('')
const controller = new AbortController()
onUnmounted(() => controller.abort())

async function load() {
  error.value = ''
  try { users.value = await adminUsers(controller.signal) }
  catch (cause) { if (!controller.signal.aborted) error.value = describeApiError(cause) }
}
void load()

function disabled(user: ManagedUser) {
  return user.disabled ?? changedDisabled.value[user.id]
}

const enabledAdminCount = computed(() =>
  (users.value ?? []).filter(user => user.roles.includes('ADMIN') && !disabled(user)).length,
)

function isLastEnabledAdmin(user: ManagedUser) {
  return user.roles.includes('ADMIN') && !disabled(user) && enabledAdminCount.value <= 1
}

async function toggleDisabled(user: ManagedUser) {
  const current = disabled(user)
  if (current === undefined || user.id === currentUser.value?.id) return
  togglingId.value = user.id
  error.value = ''
  message.value = ''
  try {
    const next = !current
    await setUserDisabled(user.id, next)
    changedDisabled.value[user.id] = next
    message.value = t(next ? 'adminDisabled' : 'adminEnabled')
    await load()
  } catch (cause) { error.value = describeApiError(cause) }
  finally { togglingId.value = undefined }
}

function saved() {
  editor.value = undefined
  message.value = t('adminSaved')
  void load()
}

function updatedDisabled(id: string, value: boolean) {
  changedDisabled.value[id] = value
  void load()
}
</script>

<template>
  <header class="admin-heading"><h1>{{ t('adminUsers') }}</h1>
    <button class="admin-btn primary" :disabled="!libraries" @click="editor = 'new'">{{ t('adminNewUser') }}</button></header>
  <p v-if="message" class="admin-message" role="status">{{ message }}</p>
  <div class="admin-block">
    <p v-if="error" class="admin-error" role="alert">{{ error }} <button class="admin-link" @click="load">{{ t('readerRetry') }}</button></p>
    <p v-else-if="!users" class="admin-meta">{{ t('opening') }}</p>
    <table v-else class="admin-table">
      <thead><tr><th scope="col">{{ t('adminAccount') }}</th><th scope="col">{{ t('adminPermissions') }}</th>
        <th scope="col" class="admin-hide-small">{{ t('libraries') }}</th>
        <th scope="col">{{ t('adminStatus') }}</th><th scope="col">{{ t('adminTaskAction') }}</th></tr></thead>
      <tbody><tr v-for="user in users" :key="user.id">
        <td><button class="admin-link admin-name" :disabled="!libraries" @click="editor = user">{{ user.email }}</button>
          <small v-if="user.id === currentUser?.id" class="admin-meta">{{ t('adminYou') }}</small></td>
        <td><span class="admin-badge">{{ t(user.roles.includes('ADMIN') ? 'meRoleAdmin' : 'meRoleUser') }}</span></td>
        <td class="admin-hide-small">{{ user.sharedAllLibraries || user.roles.includes('ADMIN') ? t('meRoleAllLibraries')
          : libraries?.filter(library => user.sharedLibrariesIds.includes(library.id)).map(library => library.name).join('、') || '—' }}</td>
        <td><span class="admin-badge" :class="disabled(user) ? 'bad' : ''">{{ t(disabled(user) === undefined ? 'adminUnknown'
          : disabled(user) ? 'adminDisabled' : 'adminEnabled') }}</span></td>
        <td>
          <span v-if="user.id === currentUser?.id || disabled(user) === undefined" class="admin-meta">—</span>
          <button v-else-if="disabled(user)" class="admin-btn small" :disabled="togglingId === user.id"
            @click="toggleDisabled(user)">{{ t('adminEnableShort') }}</button>
          <button v-else class="admin-btn small danger" :disabled="togglingId === user.id || isLastEnabledAdmin(user)"
            :title="isLastEnabledAdmin(user) ? t('adminLastAdminProtected') : undefined"
            @click="toggleDisabled(user)">{{ t('adminDisableShort') }}</button>
        </td>
      </tr></tbody>
    </table>
  </div>
  <UserEditor v-if="editor" :user="editor === 'new' ? undefined : editor"
    :disabled-state="editor === 'new' ? undefined : disabled(editor)"
    @close="editor = undefined" @saved="saved" @updated-disabled="updatedDisabled" />
</template>
