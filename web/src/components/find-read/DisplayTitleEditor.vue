<script setup lang="ts">
import { ref, useId } from 'vue'
import { describeExtError, displayTitles, writeDisplayTitle, type DisplayTitle } from '../../api/ext'
import { t } from '../../i18n'

const props = defineProps<{
  entity: 'books' | 'series'
  id: string
  original: string
  title?: DisplayTitle
  admin: boolean
}>()
const emit = defineEmits<{ updated: [title: DisplayTitle | null] }>()
const inputId = useId()
const editing = ref(false)
const draft = ref('')
const busy = ref(false)
const error = ref('')

function open() {
  draft.value = props.title?.zh || props.original
  error.value = ''
  editing.value = true
}

async function save(title: string | null) {
  if (busy.value || title === '') return
  busy.value = true
  error.value = ''
  try {
    const result = await writeDisplayTitle(props.entity, props.id, title)
    let updated = result.display_title
    if (title === null && !updated && props.entity === 'series') {
      // A one-book series can inherit a translation that only appears in the snapshot.
      const snapshot = await displayTitles().catch(() => undefined)
      updated = snapshot?.series[props.id] ?? null
    }
    emit('updated', updated)
    editing.value = false
  } catch (cause) {
    error.value = describeExtError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div v-if="title || admin" class="title-row">
    <span class="meta">{{ t('detailOriginalTitle', { title: original }) }}</span>
    <span v-if="title" class="fr-chip">{{ t(title.source === 'manual' ? 'detailManualTitle' : 'detailAutomaticTitle') }}</span>
    <button v-if="admin" type="button" class="fr-text-link" :aria-expanded="editing" :disabled="editing" @click="open">
      {{ t('detailEditTitle') }}
    </button>
  </div>
  <form v-if="admin && editing" class="fr-editor title-editor" @submit.prevent="save(draft.trim())">
    <label :for="inputId" class="meta">{{ t(entity === 'books' ? 'detailBookTitleHelp' : 'detailSeriesTitleHelp') }}</label>
    <input :id="inputId" v-model="draft" maxlength="200" :disabled="busy">
    <div class="title-row">
      <button type="submit" class="fr-button primary" :disabled="busy || !draft.trim()">{{ t('save') }}</button>
      <button type="button" class="fr-button" :disabled="busy" @click="save(null)">{{ t('detailRestoreTitle') }}</button>
      <button type="button" class="fr-button" :disabled="busy" @click="editing = false">{{ t('cancel') }}</button>
    </div>
    <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
  </form>
</template>

<style scoped>
.title-row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-block: 4px; }
.title-row .fr-chip { font-size: 11px; }
.title-editor { display: grid; gap: 6px; margin-block: 8px; }
.title-editor input { min-height: 34px; padding: 5px 8px; }
</style>
