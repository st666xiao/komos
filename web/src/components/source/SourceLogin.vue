<script setup lang="ts">
import { onMounted, ref } from 'vue'
import Drawer from '../admin/Drawer.vue'
import { getPluginCatalog, loginSource, logoutSource, type LoginField } from '../../api/plugins'
import { t } from '../../i18n'
import { pluginRequestError } from '../../lib/source-ui'
import '../../styles/admin.css'

const props = defineProps<{ id: string; name: string; fields: LoginField[]; secretsConfigured?: boolean; loggedIn?: boolean }>()
const emit = defineEmits<{ close: []; changed: [] }>()
const values = ref<Record<string, string>>(Object.create(null))
const busy = ref(false)
const error = ref('')
const configured = ref(props.secretsConfigured)

onMounted(async () => {
  if (configured.value !== undefined) return
  try { configured.value = (await getPluginCatalog()).secretsConfigured }
  catch (cause) { error.value = pluginRequestError(cause) }
})
async function submit(logout = false) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    if (logout) await logoutSource(props.id)
    else await loginSource(props.id, values.value)
    values.value = Object.create(null)
    emit('changed')
  } catch (cause) {
    error.value = pluginRequestError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Drawer :title="t('sourceLoginTitle', { name })" :busy="busy" @close="emit('close')">
    <form class="admin-drawer-form" @submit.prevent="submit()">
      <div class="admin-drawer-body admin-fields">
        <p>{{ t('sourceLoginHelp') }}</p>
        <p v-if="configured === false" class="plugin-warning">{{ t('pluginSecretWarning') }}</p>
        <label v-for="field in fields" :key="field.id" class="admin-field">
          {{ field.label }}
          <input v-model="values[field.id]" :type="field.secret ? 'password' : 'text'" autocomplete="off"
            maxlength="1024" :disabled="busy" required>
        </label>
        <p v-if="error" class="admin-error" role="alert">{{ error }}</p>
      </div>
      <footer class="admin-drawer-foot">
        <button type="button" class="admin-btn" :disabled="busy" @click="emit('close')">{{ t('adminCancel') }}</button>
        <button v-if="loggedIn || configured === false" type="button" class="admin-btn" :disabled="busy"
          @click="submit(true)">{{ t('sourceLoginLogout') }}</button>
        <button type="submit" class="admin-btn primary" :disabled="busy">{{ t('sourceLoginSubmit') }}</button>
      </footer>
    </form>
  </Drawer>
</template>

<style scoped>
.admin-fields { align-content: start; }
.plugin-warning { padding: 10px; border: 1px solid var(--hanko); color: var(--error-text); }
</style>
