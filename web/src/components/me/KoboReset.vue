<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { resetKoboSync, type PersonalKey } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import { formatDate } from './details'

const props = defineProps<{ keys: PersonalKey[] }>()
const emit = defineEmits<{ close: []; reset: [] }>()
const dialog = ref<HTMLDialogElement>()
const selected = ref(props.keys.length === 1 ? props.keys[0].id : '')
const busy = ref(false)
const error = ref('')

onMounted(() => dialog.value?.showModal())

async function reset() {
  if (busy.value || !props.keys.some(key => key.id === selected.value)) return
  busy.value = true
  error.value = ''
  try {
    await resetKoboSync(selected.value)
    emit('reset')
    dialog.value?.close()
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <dialog ref="dialog" class="sheet" aria-labelledby="kobo-reset-title" @close="emit('close')" @cancel="busy && $event.preventDefault()">
    <form @submit.prevent="reset">
      <h3 id="kobo-reset-title">{{ t('meKoboReset') }}</h3>
      <p>{{ t('meKoboResetKeyHint') }}</p>
      <label for="kobo-reset-device">{{ t('meKoboResetDevice') }}</label>
      <select id="kobo-reset-device" v-model="selected" :disabled="busy" required>
        <option disabled value="">—</option>
        <option v-for="key in keys" :key="key.id" :value="key.id">
          {{ key.comment?.trim() || t('meKoboKeyCreated', { date: formatDate(key.createdDate, true) }) }}
        </option>
      </select>
      <p v-if="error" class="me-error" role="alert">{{ error }}</p>
      <div class="acts">
        <button type="button" class="btn ghost" autofocus :disabled="busy" @click="dialog?.close()">{{ t('cancel') }}</button>
        <button type="submit" class="btn danger" :disabled="busy || !selected">{{ t('meKoboResetConfirm') }}</button>
      </div>
    </form>
  </dialog>
</template>
