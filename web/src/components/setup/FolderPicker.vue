<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { describeApiError } from '../../api/client'
import { browseDirectories, type DirectoryListing } from '../../api/filesystem'
import { t } from '../../i18n'

const path = defineModel<string>({ required: true })
const props = defineProps<{ disabled: boolean; compact?: boolean; id?: string; label?: string }>()
const emit = defineEmits<{ listed: [path: string, listing: DirectoryListing] }>()
const listing = ref<DirectoryListing>()
const listedPath = ref('')
const busy = ref(false)
const error = ref('')

async function browse(next: string, select = false) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const result = await browseDirectories(next.trim())
    if (select) path.value = next.trim()
    listedPath.value = next
    listing.value = result
    emit('listed', next.trim(), result)
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}

onMounted(() => { if (!props.compact) void browse(path.value) })
</script>

<template>
  <div>
    <label :for="id ?? 'library-folder'">{{ label ?? t('folder') }}</label>
    <div class="path">
      <input :id="id ?? 'library-folder'" v-model="path" :title="path" :disabled="disabled || busy"
        @keydown.enter.prevent="browse(path)">
      <button class="browse" type="button" :disabled="disabled || busy" @click="browse(path)">{{ t('browse') }}</button>
    </div>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <div v-if="listing" class="directories" :aria-label="t('serverFolders')" :aria-busy="busy">
      <button
        v-if="listing.parent !== undefined"
        type="button"
        class="parent"
        :disabled="disabled || busy"
        @click="browse(listing.parent, true)"
      ><strong>{{ t('parentFolder') }}</strong><span>{{ listing.parent || t('serverFolders') }}</span></button>
      <p v-if="listedPath" class="listed-path meta">{{ listedPath }}</p>
      <button v-for="dir in listing.directories" :key="dir.path" class="directory" type="button"
        :disabled="disabled || busy" @click="browse(dir.path, true)">
        <span aria-hidden="true">▸</span>{{ dir.name }}
      </button>
      <p v-if="!listing.directories.length" class="empty">{{ t('emptyFolder') }}</p>
    </div>
  </div>
</template>

<style scoped>
label { display: block; margin-bottom: 6px; font-size: 12px; color: var(--dim); }
.path { display: flex; gap: 6px; }
input { min-width: 0; flex: 1; height: 42px; background: var(--raised); border: 1px solid var(--line); padding: 0 12px; }
.browse { border: 1px solid var(--line); border-radius: var(--btn-radius); padding: 0 12px; }
.browse:hover, .directories button:hover { background: var(--raised-2); }
.directories { margin-top: 8px; max-height: clamp(120px, 21dvh, 210px); overflow: auto; border: 1px solid var(--line); }
.directories button { display: flex; gap: 8px; width: 100%; text-align: start; overflow-wrap: anywhere; border-bottom: 1px solid var(--line); }
.parent, .directory, .listed-path, .empty { padding: 8px 12px; }
.parent { align-items: baseline; justify-content: space-between; }
.parent strong { flex: none; white-space: nowrap; font-weight: 400; }
.parent span { min-width: 0; text-align: end; font: 11px/1.4 var(--mono); color: var(--dim); }
.directory { font-size: 13px; }
.directory span { color: var(--hanko); }
.listed-path { background: var(--raised); border-inline-start: 3px solid var(--hanko); overflow-wrap: anywhere; }
.empty { color: var(--dim); }
.error { color: var(--error-text); margin-top: 8px; }
</style>
