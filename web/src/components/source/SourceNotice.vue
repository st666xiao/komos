<script setup lang="ts">
import { computed } from 'vue'
import { t } from '../../i18n'
import type { SourceFailure } from '../../lib/plugins'

const props = defineProps<{ failure: SourceFailure; query?: string; canLogin?: boolean }>()
const emit = defineEmits<{ retry: []; login: [] }>()
const title = computed(() => {
  switch (props.failure.kind) {
    case 'empty': return props.query ? t('sourceEmptyQuery', { q: props.query }) : t('sourceEmptyBrowse')
    case 'login-required': return t('sourceLoginNeeded')
    case 'network': return t('sourceNetwork')
    case 'timeout': return t('sourceTimeout')
    case 'busy': return t('sourceBusy')
    default: return t('sourceUnavailable')
  }
})
const hint = computed(() => {
  switch (props.failure.kind) {
    case 'empty': return props.query ? t('sourceEmptyHint') : ''
    case 'login-required': return t(props.canLogin ? 'sourceLoginHelp' : 'sourceLoginAskAdmin')
    case 'network': return t('sourceNetworkHint')
    case 'timeout': return t('sourceTimeoutHint')
    case 'busy': return props.failure.retryAfterSeconds === undefined ? ''
      : t('sourceBusyWait', { seconds: props.failure.retryAfterSeconds })
    default: return ''
  }
})
</script>

<template>
  <div class="source-notice" :class="{ failure: failure.kind !== 'empty' && failure.kind !== 'login-required' }"
    :role="failure.kind === 'empty' ? 'status' : 'alert'">
    <div><b>{{ title }}</b><p v-if="hint">{{ hint }}</p></div>
    <button v-if="failure.kind === 'login-required' && canLogin" type="button" class="admin-btn" @click="emit('login')">{{ t('pluginLogin') }}</button>
    <button v-else-if="failure.kind !== 'login-required' && failure.kind !== 'empty'" type="button" class="admin-btn" @click="emit('retry')">{{ t('sourceRetry') }}</button>
  </div>
</template>
