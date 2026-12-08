<script setup lang="ts">
import { ref } from 'vue'
import { describeApiError } from '../../api/client'
import {
  acceptProfileCandidate,
  rejectProfileCandidate,
  type CreatorKind,
  type CreatorProfile,
  type ProfileCandidate,
} from '../../api/creators'
import { t } from '../../i18n'
import { creatorInitial, formatCandidateReasons } from '../../lib/creatorProfiles'

const props = defineProps<{
  kind: CreatorKind
  name: string
  candidates: ProfileCandidate[]
}>()

const emit = defineEmits<{
  accepted: [profile: CreatorProfile]
  rejected: [tag: string]
}>()

const busyTag = ref('')
const error = ref('')

async function onAccept(tag: string) {
  if (busyTag.value) return
  busyTag.value = tag
  error.value = ''
  try {
    const updated = await acceptProfileCandidate(props.kind, props.name, tag)
    emit('accepted', updated)
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busyTag.value = ''
  }
}

async function onReject(tag: string) {
  if (busyTag.value) return
  busyTag.value = tag
  error.value = ''
  try {
    await rejectProfileCandidate(props.kind, props.name, tag)
    emit('rejected', tag)
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busyTag.value = ''
  }
}
</script>

<template>
  <section v-if="candidates.length" class="guess">
    <h3>{{ t('creatorCandidatesTitle') }}</h3>
    <p class="sub">{{ t('creatorCandidatesSub') }}</p>
    <p v-if="error" class="fr-message" role="alert">{{ error }}</p>

    <div v-for="item in candidates" :key="item.tag" class="g-row">
      <img
        v-if="item.avatarUrl"
        class="avatar"
        :src="item.avatarUrl"
        :alt="item.name"
      >
      <span v-else class="avatar none small" aria-hidden="true">{{ creatorInitial(item.name || item.tag) }}</span>

      <span class="g-info">
        <b>{{ item.name }}</b>
        <span v-if="item.tag && item.tag.toLowerCase() !== item.name.toLowerCase()" class="meta"> · {{ item.tag }}</span>
        <span class="why">{{ formatCandidateReasons(item, kind) }}</span>
      </span>

      <span class="act">
        <button
          type="button"
          class="yes"
          :disabled="busyTag === item.tag"
          @click="onAccept(item.tag)"
        >{{ t('creatorCandidateYes') }}</button>
        <button
          type="button"
          :disabled="busyTag === item.tag"
          @click="onReject(item.tag)"
        >{{ t('creatorCandidateNo') }}</button>
      </span>
    </div>
  </section>
</template>

<style scoped src="../../styles/creators.css"></style>
