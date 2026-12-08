<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { createApiKey, revokeApiKey, type PersonalKey } from '../../api/me'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'
import CopyValue from './CopyValue.vue'

const props = defineProps<{ revoke?: PersonalKey }>()
const emit = defineEmits<{ close: []; created: [key: PersonalKey]; revoked: [id: string] }>()
const dialog = ref<HTMLDialogElement>()
const comment = ref('')
const secret = ref('')
const error = ref('')
const busy = ref(false)
let visible = true

function discard() {
  visible = false
  secret.value = ''
  dialog.value?.close()
}

function close() {
  if (!busy.value) discard()
}

onMounted(() => {
  dialog.value?.showModal()
  window.addEventListener('pagehide', discard)
})
onUnmounted(() => {
  visible = false
  secret.value = ''
  window.removeEventListener('pagehide', discard)
})

async function submit() {
  if (busy.value || secret.value || (!props.revoke && !comment.value.trim())) return
  busy.value = true
  error.value = ''
  try {
    if (props.revoke) {
      await revokeApiKey(props.revoke.id)
      if (visible) {
        emit('revoked', props.revoke.id)
        dialog.value?.close()
      }
    } else {
      const { key, ...details } = await createApiKey(comment.value.trim())
      if (visible) {
        secret.value = key
        emit('created', details)
      }
    }
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <dialog ref="dialog" class="sheet" aria-labelledby="key-dialog-title"
    @close="emit('close')" @cancel.prevent="close">
    <form @submit.prevent="submit">
      <p v-if="secret" class="kicker">{{ t('meOneTime') }}</p>
      <h3 id="key-dialog-title">{{ revoke ? t('meRevoke') : secret ? t('meKeyFor', { name: comment.trim() }) : t('meNewKey') }}</h3>
      <template v-if="revoke">
        <p>{{ t('meRevokeHint', { name: revoke.comment }) }}</p>
      </template>
      <template v-else-if="secret">
        <p class="meta">{{ t('meOneTimeHint') }}</p>
        <CopyValue class="key-value" :value="secret" :label="t('meCopyKey')" secret />
      </template>
      <template v-else>
        <label for="key-comment">{{ t('meComment') }}</label>
        <input id="key-comment" v-model="comment" required maxlength="160" autocomplete="off" autofocus>
      </template>
      <p v-if="error" class="me-error" role="alert">{{ error }}</p>
      <div class="acts">
        <button type="button" class="btn ghost" :disabled="busy" @click="close">{{ secret ? t('meKeyNoted') : t('cancel') }}</button>
        <button v-if="!secret" type="submit" class="btn" :class="revoke ? 'danger' : 'primary'"
          :disabled="busy || (!revoke && !comment.trim())">
          {{ revoke ? t('meRevokeConfirm') : t('meGenerateKey') }}
        </button>
      </div>
    </form>
  </dialog>
</template>
