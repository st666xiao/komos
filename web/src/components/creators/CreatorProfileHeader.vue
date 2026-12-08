<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { CreatorProfile } from '../../api/creators'
import { t } from '../../i18n'
import { creatorInitial, formatCreatorLink, formatProfileAttribution } from '../../lib/creatorProfiles'

const props = defineProps<{
  name: string
  profile?: CreatorProfile
  admin: boolean
}>()

const emit = defineEmits<{
  edit: []
}>()

const avatarBroken = ref(false)
watch(() => props.profile?.avatarUrl, () => {
  avatarBroken.value = false
})

const showAvatar = computed(() => Boolean(props.profile?.avatarUrl && !avatarBroken.value))
const formattedLinks = computed(() =>
  (props.profile?.links ?? [])
    .map(formatCreatorLink)
    .filter((item): item is NonNullable<typeof item> => item !== null),
)
const hasBio = computed(() => Boolean(props.profile?.bio?.trim()))
const hasAnyProfile = computed(() =>
  Boolean(props.profile?.hasProfile && (hasBio.value || formattedLinks.value.length > 0 || showAvatar.value)),
)
const attribution = computed(() => formatProfileAttribution(props.profile))
</script>

<template>
  <div>
    <div class="who">
      <img
        v-if="showAvatar && profile?.avatarUrl"
        class="avatar"
        :src="profile.avatarUrl"
        :alt="t('creatorProfileAvatarAlt', { name })"
        @error="avatarBroken = true"
      >
      <span v-else class="avatar none" aria-hidden="true">{{ creatorInitial(name) }}</span>
      <div class="who-body">
        <slot />
      </div>
    </div>

    <p v-if="hasAnyProfile && hasBio" class="bio">{{ profile?.bio }}</p>

    <div v-if="hasAnyProfile && formattedLinks.length" class="links">
      <a
        v-for="item in formattedLinks"
        :key="item.href"
        :href="item.href"
        target="_blank"
        rel="noopener noreferrer"
      >
        <i>{{ item.site }}</i>
        <span>{{ item.handle }}</span>
      </a>
    </div>

    <p v-if="hasAnyProfile" class="src">
      <span>{{ attribution }}</span>
      <button v-if="admin" type="button" @click="emit('edit')">{{ t('creatorProfileEdit') }}</button>
    </p>
  </div>
</template>

<style scoped src="../../styles/creators.css"></style>
