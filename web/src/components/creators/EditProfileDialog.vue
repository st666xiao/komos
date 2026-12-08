<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  deleteCreatorProfile,
  getCreatorProfile,
  refreshCreatorProfile,
  updateCreatorProfile,
  uploadCreatorAvatar,
  type CreatorKind,
  type CreatorLink,
  type CreatorProfile,
} from '../../api/creators'
import { t } from '../../i18n'
import { creatorInitial } from '../../lib/creatorProfiles'

const MAX_AVATAR_BYTES = 5 * 1024 * 1024

const props = defineProps<{
  kind: CreatorKind
  name: string
  profile?: CreatorProfile
}>()

const emit = defineEmits<{
  close: []
  saved: [profile: CreatorProfile]
}>()

const bio = ref('')
const links = ref<CreatorLink[]>([])
const textDirty = ref(false)
const avatarFile = ref<File | null>(null)
const previewObjectUrl = ref('')
const pixivError = ref<string | null>(null)
const pixivUserId = ref<string | null>(null)
const hasUserLayer = ref(false)
const saving = ref(false)
const refreshing = ref(false)
const clearing = ref(false)
const confirmClear = ref(false)
const error = ref('')
const status = ref('')

function revokePreview() {
  if (previewObjectUrl.value) {
    URL.revokeObjectURL(previewObjectUrl.value)
    previewObjectUrl.value = ''
  }
}

onUnmounted(revokePreview)

function syncFromProfile(p: CreatorProfile | undefined) {
  bio.value = p?.bio ?? ''
  links.value = (p?.links ?? []).map(item => ({ label: item.label, url: item.url }))
  textDirty.value = false
  pixivError.value = p?.pixivLastError ?? null
  pixivUserId.value = p?.pixivUserId ?? null
  hasUserLayer.value = Boolean(
    p && (p.bioSource === 'user' || p.linksSource === 'user' || p.avatarSource === 'user'),
  )
}

watch(() => props.profile, p => {
  syncFromProfile(p)
}, { immediate: true })

const effectiveAvatarUrl = computed(() => previewObjectUrl.value || props.profile?.avatarUrl || '')

function markDirty() {
  textDirty.value = true
}

function addLink() {
  links.value.push({ label: '', url: '' })
  textDirty.value = true
}

function removeLink(index: number) {
  links.value.splice(index, 1)
  textDirty.value = true
}

function onAvatarChange(event: Event) {
  error.value = ''
  const input = event.target as HTMLInputElement
  const file = input.files?.[0] ?? null
  if (!file) return
  if (file.size > MAX_AVATAR_BYTES) {
    error.value = t('creatorProfileAvatarTooLarge')
    input.value = ''
    return
  }
  revokePreview()
  avatarFile.value = file
  previewObjectUrl.value = URL.createObjectURL(file)
}

function validateLinks(): CreatorLink[] | null {
  const cleaned: CreatorLink[] = []
  for (const item of links.value) {
    const rawUrl = item.url.trim()
    if (!rawUrl) continue
    try {
      const parsed = new URL(rawUrl)
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
        error.value = t('creatorProfileInvalidUrl')
        return null
      }
      cleaned.push({ label: item.label.trim(), url: parsed.toString() })
    } catch {
      error.value = t('creatorProfileInvalidUrl')
      return null
    }
  }
  return cleaned
}

async function onSave() {
  if (saving.value || refreshing.value || clearing.value) return
  error.value = ''
  status.value = ''

  const cleanedLinks = validateLinks()
  if (cleanedLinks === null) return

  saving.value = true
  try {
    let latest: CreatorProfile | undefined
    if (textDirty.value || !avatarFile.value) {
      latest = await updateCreatorProfile(props.kind, props.name, {
        bio: bio.value.trim() || null,
        links: cleanedLinks,
        source: 'manual',
      })
    }
    if (avatarFile.value) {
      latest = await uploadCreatorAvatar(props.kind, props.name, avatarFile.value)
    }
    if (!latest) {
      latest = await getCreatorProfile(props.kind, props.name)
    }
    emit('saved', latest)
    emit('close')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    saving.value = false
  }
}

async function onRefreshPixiv() {
  if (saving.value || refreshing.value || clearing.value) return
  refreshing.value = true
  error.value = ''
  status.value = ''
  try {
    const latest = await refreshCreatorProfile(props.kind, props.name)
    syncFromProfile(latest)
    emit('saved', latest)
    status.value = latest.pixivLastError ? '' : t('creatorProfilePixivRefreshed')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    refreshing.value = false
  }
}

async function onClearMine() {
  if (saving.value || refreshing.value || clearing.value) return
  clearing.value = true
  error.value = ''
  status.value = ''
  try {
    await deleteCreatorProfile(props.kind, props.name)
    const latest = await getCreatorProfile(props.kind, props.name)
    emit('saved', latest)
    emit('close')
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    clearing.value = false
  }
}
</script>

<template>
  <div class="cr-scrim" @click.self="emit('close')" @keydown.esc.stop="emit('close')">
    <div class="cr-dlg cr-edit-dlg" role="dialog" aria-modal="true" aria-labelledby="cp-edit-title">
      <h2 id="cp-edit-title">{{ t('creatorProfileEditTitle') }} · {{ name }}</h2>
      <p class="sub">{{ t('creatorProfileEditSub') }}</p>

      <p v-if="error" class="fr-message" role="alert">{{ error }}</p>
      <p v-else-if="status" class="fr-message" role="status">{{ status }}</p>

      <div class="cp-avatar-row">
        <img v-if="effectiveAvatarUrl" class="avatar" :src="effectiveAvatarUrl" :alt="name">
        <span v-else class="avatar none" aria-hidden="true">{{ creatorInitial(name) }}</span>
        <div class="cp-avatar-ctrl">
          <label class="cr-btn ghost cp-upload-btn">
            <span>{{ t('creatorProfileAvatarChoose') }}</span>
            <input
              type="file"
              accept="image/jpeg,image/png,image/webp,image/gif,image/avif"
              hidden
              @change="onAvatarChange"
            >
          </label>
          <p class="meta">{{ t('creatorProfileAvatarHint') }}</p>
        </div>
      </div>

      <label class="cp-field">
        <span class="lbl">{{ t('creatorProfileBio') }}</span>
        <textarea
          v-model="bio"
          rows="4"
          :placeholder="t('creatorProfileBioPlaceholder')"
          @input="markDirty"
        />
      </label>

      <div class="cp-field">
        <div class="cp-field-head">
          <span class="lbl">{{ t('creatorProfileLinks') }}</span>
          <button type="button" class="cr-chip" @click="addLink">+ {{ t('creatorProfileAddLink') }}</button>
        </div>
        <div v-for="(item, idx) in links" :key="idx" class="cp-link-row">
          <input
            v-model="item.label"
            type="text"
            class="cp-link-site"
            :placeholder="t('creatorProfileLinkSitePlaceholder')"
            :aria-label="t('creatorProfileLinkSitePlaceholder')"
            @input="markDirty"
          >
          <input
            v-model="item.url"
            type="url"
            class="cp-link-url"
            :placeholder="t('creatorProfileLinkUrlPlaceholder')"
            :aria-label="t('creatorProfileLinkUrlPlaceholder')"
            @input="markDirty"
          >
          <button type="button" class="cr-chip" @click="removeLink(idx)">{{ t('creatorProfileRemoveLink') }}</button>
        </div>
      </div>

      <div class="cp-pixiv-box">
        <div class="cp-pixiv-row">
          <span class="meta">Pixiv{{ pixivUserId ? ` · ID ${pixivUserId}` : '' }}</span>
          <button
            type="button"
            class="cr-btn ghost cp-small-btn"
            :disabled="refreshing || saving || clearing"
            @click="onRefreshPixiv"
          >{{ refreshing ? t('creatorProfilePixivRefreshing') : t('creatorProfilePixivRefresh') }}</button>
        </div>
        <p v-if="pixivError" class="cp-pixiv-err" role="alert">
          {{ t('creatorProfilePixivError', { error: pixivError }) }}
        </p>
      </div>

      <div v-if="confirmClear" class="warn">
        <p>{{ t('creatorProfileClearConfirmHint') }}</p>
        <div class="cp-confirm-acts">
          <button type="button" class="cr-btn ghost cp-small-btn" :disabled="clearing" @click="confirmClear = false">{{ t('cancel') }}</button>
          <button type="button" class="cr-btn primary cp-small-btn" :disabled="clearing" @click="onClearMine">{{ t('creatorProfileClearConfirmAction') }}</button>
        </div>
      </div>

      <div class="foot cp-foot-split">
        <button
          v-if="hasUserLayer || profile?.hasProfile"
          type="button"
          class="cr-btn ghost cp-danger-btn"
          :disabled="saving || refreshing || clearing"
          @click="confirmClear = true"
        >{{ t('creatorProfileClearMine') }}</button>
        <span class="cp-foot-right">
          <button type="button" class="cr-btn ghost" :disabled="saving || clearing" @click="emit('close')">{{ t('cancel') }}</button>
          <button type="button" class="cr-btn primary" :disabled="saving || clearing" @click="onSave">{{ t('save') }}</button>
        </span>
      </div>
    </div>
  </div>
</template>

<style scoped src="../../styles/creators.css"></style>
