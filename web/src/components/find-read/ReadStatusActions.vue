<script setup lang="ts">
import { ref } from 'vue'
import { setRead } from '../../api/catalogManagement'
import { describeApiError } from '../../api/client'
import { t } from '../../i18n'

const props = defineProps<{
  entity: 'books' | 'series'
  id: string
  canMarkRead: boolean
  canMarkUnread: boolean
  refresh: () => Promise<void>
}>()

const pending = ref(false)
const error = ref('')

async function mark(read: boolean) {
  if (pending.value) return
  pending.value = true
  error.value = ''
  try {
    await setRead(props.entity, props.id, read)
    await props.refresh()
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    pending.value = false
  }
}
</script>

<template>
  <button v-if="canMarkRead" class="fr-button" type="button" :disabled="pending" @click="mark(true)">{{ t('markRead') }}</button>
  <button v-if="canMarkUnread" class="fr-button" type="button" :disabled="pending" @click="mark(false)">{{ t('markUnread') }}</button>
  <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
</template>
