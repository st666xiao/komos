<script setup lang="ts">
import { computed, inject, ref, shallowRef, watch } from 'vue'
import {
  changeUserEmail, deleteUser, listSeriesForPolicy, resetUserPassword, saveUser, setUserDisabled,
  type ManagedUser, type UserPolicy,
} from '../../api/admin'
import { describeApiError } from '../../api/client'
import type { Series } from '../../api/series'
import { t } from '../../i18n'
import { currentUser } from '../../router'
import MeLogins from '../me/MeLogins.vue'
import { adminContext } from './context'
import Drawer from './Drawer.vue'
import '../../styles/me.css'

const props = defineProps<{ user?: ManagedUser; disabledState?: boolean }>()
const emit = defineEmits<{ close: []; saved: []; updatedDisabled: [id: string, disabled: boolean] }>()
const { libraries, revision } = inject(adminContext)!
const tabs = { permissions: 'adminPermissions', libraries: 'libraries', limits: 'adminRestrictions', account: 'adminAccount' } as const
const tab = ref<keyof typeof tabs>(props.user ? 'permissions' : 'account')
const roleLabels = {
  ADMIN: 'meRoleAdmin', FILE_DOWNLOAD: 'meRoleDownload', PAGE_STREAMING: 'meRoleStreaming',
  KOBO_SYNC: 'meRoleKobo', KOREADER_SYNC: 'meRoleKOReader',
} as const
const self = computed(() => Boolean(props.user && props.user.id === currentUser.value?.id))
const email = ref(props.user?.email ?? '')
const password = ref('')
const roles = ref(props.user?.roles.filter(role => role in roleLabels) ?? ['PAGE_STREAMING'])
const allLibraries = ref(props.user?.sharedAllLibraries ?? true)
const libraryIds = ref([...(props.user?.sharedLibrariesIds ?? [])])
const restriction = ref<'' | 'ALLOW_ONLY' | 'EXCLUDE'>(props.user?.ageRestriction?.restriction ?? '')
const age = ref<number | ''>(props.user?.ageRestriction?.age ?? 18)
const labelsAllow = ref([...(props.user?.labelsAllow ?? [])])
const labelsExclude = ref([...(props.user?.labelsExclude ?? [])])
const allowInput = ref('')
const excludeInput = ref('')
const busy = ref(false)
const error = ref('')
const status = ref('')
const operation = ref<'disable' | 'enable' | 'reset' | 'delete'>()
const resets = {
  disable: 'adminConfirmDisable', enable: 'adminConfirmEnable', reset: 'adminConfirmReset', delete: 'adminConfirmDeleteUser',
} as const

function normalizeLabels(labels: string[], draft: string) {
  return [...new Set([...labels, draft].map(label => label.trim().toLowerCase()).filter(Boolean))]
}

function addLabel(kind: 'allow' | 'exclude') {
  const [labels, draft] = kind === 'allow' ? [labelsAllow, allowInput] : [labelsExclude, excludeInput]
  labels.value = normalizeLabels(labels.value, draft.value)
  draft.value = ''
}

const ageValid = computed(() => !restriction.value || (typeof age.value === 'number'
  && Number.isInteger(age.value) && age.value >= 0 && age.value <= 4294967295))

const policy = computed<UserPolicy>(() => {
  const excluded = normalizeLabels(labelsExclude.value, excludeInput.value)
  return {
    roles: roles.value,
    sharedLibraries: { all: allLibraries.value, libraryIds: libraryIds.value },
    ageRestriction: restriction.value && ageValid.value ? { age: Number(age.value), restriction: restriction.value } : null,
    labelsAllow: normalizeLabels(labelsAllow.value, allowInput.value).filter(label => !excluded.includes(label)),
    labelsExclude: excluded,
  }
})

const catalog = shallowRef<Series[]>()
const catalogError = ref(false)
const canCount = computed(() => {
  const viewer = currentUser.value
  return Boolean(viewer?.roles.includes('ADMIN') && !viewer.ageRestriction && !viewer.labelsAllow.length && !viewer.labelsExclude.length)
})
watch([tab, revision], async (_, __, cleanup) => {
  if (tab.value !== 'limits' || !canCount.value) return
  const request = new AbortController()
  cleanup(() => request.abort())
  catalogError.value = false
  try {
    const rows = await listSeriesForPolicy(request.signal)
    if (!request.signal.aborted) catalog.value = rows
  } catch {
    if (!request.signal.aborted) { catalog.value = undefined; catalogError.value = true }
  }
}, { immediate: true })

const visibleCount = computed(() => {
  if (!catalog.value || !canCount.value || !ageValid.value) return undefined
  const { roles, sharedLibraries, ageRestriction, labelsAllow, labelsExclude } = policy.value
  if (catalog.value.some(series => !Array.isArray(series.metadata.sharingLabels))) return undefined
  return catalog.value.filter(series => {
    if (!roles.includes('ADMIN') && !sharedLibraries.all && !sharedLibraries.libraryIds.includes(series.libraryId)) return false
    const age = series.metadata.ageRating
    // Match SQLite lower(trim(...)) on stored sharing labels.
    const tags = series.metadata.sharingLabels!.map(label => label.replace(/^ +| +$/g, '').replace(/[A-Z]/g, letter => letter.toLowerCase()))
    const allowAge = ageRestriction?.restriction === 'ALLOW_ONLY'
    const allowed = (!allowAge && !labelsAllow.length) || (allowAge && age != null && age <= ageRestriction.age)
      || tags.some(tag => labelsAllow.includes(tag))
    return allowed && !(ageRestriction?.restriction === 'EXCLUDE' && age != null && age >= ageRestriction.age)
      && !tags.some(tag => labelsExclude.includes(tag))
  }).length
})

async function save() {
  if (self.value) return
  if (!props.user && (!email.value.trim() || !password.value.trim())) {
    tab.value = 'account'
    error.value = t('adminAccountRequired')
    return
  }
  const newEmail = email.value.trim()
  if (!newEmail) { tab.value = 'account'; error.value = t('adminEmailRequired'); return }
  if (!ageValid.value) { tab.value = 'limits'; error.value = t('adminInvalidAge'); return }
  busy.value = true
  error.value = ''
  try {
    // The email can be refused as a duplicate, so settle it before the rest is saved.
    if (props.user && newEmail !== props.user.email) await changeUserEmail(props.user.id, newEmail)
    await saveUser(policy.value, props.user ? { id: props.user.id } : { email: newEmail, password: password.value })
    password.value = ''
    emit('saved')
  } catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}

async function accountAction() {
  if (!props.user || self.value || !operation.value) return
  const id = props.user.id
  busy.value = true
  error.value = ''
  status.value = ''
  try {
    if (operation.value === 'delete') {
      await deleteUser(id)
      emit('saved')
    } else if (operation.value === 'reset') {
      await resetUserPassword(id, password.value)
      status.value = t('adminPasswordChanged')
    } else {
      const disabled = operation.value === 'disable'
      await setUserDisabled(id, disabled)
      emit('updatedDisabled', id, disabled)
      status.value = t(disabled ? 'adminDisabled' : 'adminEnabled')
    }
    password.value = ''
    operation.value = undefined
  } catch (cause) { error.value = describeApiError(cause) }
  finally { busy.value = false }
}
</script>

<template>
  <Drawer :title="user?.email ?? t('adminNewUser')" :busy="busy" @close="emit('close')">
    <nav class="admin-tabs" :aria-label="t('adminUserEditor')">
      <button v-for="(label, value) in tabs" :key="value" type="button" :aria-pressed="tab === value" :disabled="busy"
        @click="tab = value">{{ t(label) }}</button>
    </nav>
    <form class="admin-drawer-form" novalidate @submit.prevent="save">
      <div class="admin-drawer-body">
        <p v-if="self" class="admin-meta">{{ t('adminSelf') }}</p>
        <fieldset :disabled="busy || self">
          <div v-show="tab === 'permissions'" class="admin-fields">
            <label v-for="(name, role) in roleLabels" :key="role" class="admin-check">
              <input v-model="roles" :value="role" type="checkbox">{{ t(name) }}
            </label>
          </div>
          <div v-show="tab === 'libraries'" class="admin-fields">
            <label class="admin-check"><input v-model="allLibraries" type="checkbox" :disabled="roles.includes('ADMIN')">{{ t('adminAllLibraries') }}</label>
            <label v-for="library in libraries" :key="library.id" class="admin-check">
              <input v-model="libraryIds" :value="library.id" type="checkbox" :disabled="allLibraries || roles.includes('ADMIN')">{{ library.name }}
            </label>
          </div>
          <div v-show="tab === 'limits'" class="admin-fields">
            <label class="admin-field">{{ t('adminAge') }}<select v-model="restriction">
              <option value="">{{ t('adminUnrestricted') }}</option><option value="ALLOW_ONLY">{{ t('adminAllowAge') }}</option>
              <option value="EXCLUDE">{{ t('adminExcludeAge') }}</option>
            </select></label>
            <label v-if="restriction" class="admin-field">{{ t('adminYears') }}<input v-model.number="age" type="number" min="0" step="1"></label>
            <div>
              <div v-if="labelsAllow.length" class="admin-actions">
                <button v-for="label in labelsAllow" :key="label" type="button" class="admin-chip"
                  :aria-label="t('adminRemoveLabel', { label })" @click="labelsAllow = labelsAllow.filter(value => value !== label)">{{ label }} ×</button>
              </div>
              <div class="admin-inline-field">
                <label class="admin-field">{{ t('adminAllowLabels') }}<input v-model="allowInput" @keydown.enter.prevent="addLabel('allow')"></label>
                <button type="button" class="admin-btn small" :disabled="!allowInput.trim()" @click="addLabel('allow')">{{ t('adminAddLabel') }}</button>
              </div>
            </div>
            <div>
              <div v-if="labelsExclude.length" class="admin-actions">
                <button v-for="label in labelsExclude" :key="label" type="button" class="admin-chip"
                  :aria-label="t('adminRemoveLabel', { label })" @click="labelsExclude = labelsExclude.filter(value => value !== label)">{{ label }} ×</button>
              </div>
              <div class="admin-inline-field">
                <label class="admin-field">{{ t('adminExcludeLabels') }}<input v-model="excludeInput" @keydown.enter.prevent="addLabel('exclude')"></label>
                <button type="button" class="admin-btn small" :disabled="!excludeInput.trim()" @click="addLabel('exclude')">{{ t('adminAddLabel') }}</button>
              </div>
            </div>
            <small class="admin-meta">{{ t('adminLabelsHelp') }}</small>
            <p class="admin-preview" role="status">{{ visibleCount !== undefined ? t('adminVisibleSeries', { count: visibleCount })
              : t(!canCount || catalogError || !ageValid || catalog ? 'adminPreviewUnavailable' : 'opening') }}</p>
          </div>
          <div v-show="tab === 'account'" class="admin-fields">
            <label class="admin-field">{{ t('adminEmail') }}<input v-model="email" type="email" autocomplete="off"></label>
            <label v-if="!user" class="admin-field">{{ t('adminInitialPassword') }}<input v-model="password" type="password" autocomplete="new-password"></label>
            <template v-else-if="!self">
              <p v-if="disabledState === undefined" class="admin-meta">{{ t('adminDisabledUnknown') }}</p>
              <div class="admin-actions">
                <button type="button" class="admin-btn small" @click="operation = 'reset'">{{ t('adminResetPassword') }}</button>
                <button v-if="disabledState !== true" type="button" class="admin-btn small danger" @click="operation = 'disable'; password = ''">{{ t('adminDisableUser') }}</button>
                <button v-if="disabledState !== false" type="button" class="admin-btn small" @click="operation = 'enable'; password = ''">{{ t('adminEnableUser') }}</button>
                <button type="button" class="admin-btn small danger" @click="operation = 'delete'; password = ''">{{ t('adminDeleteUser') }}</button>
              </div>
              <div v-if="operation" class="admin-danger-zone">
                <label v-if="operation === 'reset'" class="admin-field">{{ t('adminNewPassword') }}<input v-model="password" type="password" autocomplete="new-password"></label>
                <p v-else>{{ t('adminConfirmAccount', { email: user.email }) }}</p>
                <div class="admin-actions">
                  <button type="button" class="admin-btn danger" :disabled="operation === 'reset' && !password.trim()" @click="accountAction">{{ t(resets[operation]) }}</button>
                  <button type="button" class="admin-btn" @click="operation = undefined; password = ''">{{ t('adminBack') }}</button>
                </div>
              </div>
              <p v-if="status" role="status">{{ status }}</p>
            </template>
          </div>
        </fieldset>
        <div v-if="user && tab === 'account'" class="me-room admin-account-logins"><MeLogins :participant="user" /></div>
      </div>
      <p v-if="error" class="admin-error admin-drawer-error" role="alert">{{ error }}</p>
      <footer class="admin-drawer-foot">
        <span v-if="user && !self" class="admin-meta">{{ t('adminUserSaveHint') }}</span>
        <button type="button" class="admin-btn" :disabled="busy" @click="emit('close')">{{ t('adminCancel') }}</button>
        <button v-if="!self" class="admin-btn primary" :disabled="busy || !!operation">{{ t('adminSave') }}</button>
      </footer>
    </form>
  </Drawer>
</template>
