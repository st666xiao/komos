<script setup lang="ts">
import { ref } from 'vue'
import { t } from '../../i18n'

const props = defineProps<{
  modelValue: string[]
  suggestions?: string[]
  inputId?: string
  placeholder?: string
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string[]]
}>()

const draft = ref('')
const listId = props.inputId ? `${props.inputId}-suggestions` : undefined

function addValues(raw: string) {
  const parts = raw
    .split(',')
    .map(item => item.trim())
    .filter(Boolean)
  if (!parts.length) {
    draft.value = ''
    return
  }
  const next = [...props.modelValue]
  const seen = new Set(next.map(item => item.toLowerCase()))
  for (const part of parts) {
    const key = part.toLowerCase()
    if (!seen.has(key)) {
      seen.add(key)
      next.push(part)
    }
  }
  draft.value = ''
  if (next.length !== props.modelValue.length) emit('update:modelValue', next)
}

function removeAt(index: number) {
  const next = props.modelValue.filter((_, idx) => idx !== index)
  emit('update:modelValue', next)
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Enter' || event.key === ',') {
    event.preventDefault()
    addValues(draft.value)
  } else if (event.key === 'Backspace' && !draft.value && props.modelValue.length > 0) {
    removeAt(props.modelValue.length - 1)
  }
}
</script>

<template>
  <div class="ed-tagbox">
    <span v-for="(tag, idx) in modelValue" :key="tag + '-' + idx" class="ed-chip">
      <span>{{ tag }}</span>
      <button type="button" :aria-label="t('editRemoveTag', { tag })" @click="removeAt(idx)">×</button>
    </span>
    <input
      :id="inputId"
      v-model="draft"
      type="text"
      :list="suggestions?.length ? listId : undefined"
      :placeholder="placeholder ?? t('editTagPlaceholder')"
      @keydown="onKeydown"
      @blur="draft.trim() && addValues(draft)"
    >
    <datalist v-if="suggestions?.length && listId" :id="listId">
      <option v-for="item in suggestions" :key="item" :value="item" />
    </datalist>
  </div>
</template>
