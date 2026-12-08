<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { describeApiError } from '../api/client'
import { currentUser, logoutCurrentUser } from '../router'
import { t } from '../i18n'
import MeOverview from '../components/me/MeOverview.vue'
import MeDevices from '../components/me/MeDevices.vue'
import MeKeys from '../components/me/MeKeys.vue'
import MeLogins from '../components/me/MeLogins.vue'
import MeAccount from '../components/me/MeAccount.vue'
import MeDisplay from '../components/me/MeDisplay.vue'
import MeReading from '../components/me/MeReading.vue'
import MeAppearance from '../components/me/MeAppearance.vue'
import '../styles/me.css'

const route = useRoute()
const pages = {
  appearance: { label: 'meAppearance', component: MeAppearance },
  display: { label: 'meDisplay', component: MeDisplay },
  reading: { label: 'meReading', component: MeReading },
  devices: { label: 'meDevices', component: MeDevices },
  'api-keys': { label: 'meKeys', component: MeKeys },
  logins: { label: 'meLogins', component: MeLogins },
  account: { label: 'meAccount', component: MeAccount },
} as const

const navGroups = [
  { title: null, items: [{ section: '', label: 'meOverview' }] },
  {
    title: 'meGroupReading',
    items: [
      { section: 'appearance', label: 'meAppearance' },
      { section: 'display', label: 'meDisplay' },
      { section: 'reading', label: 'meReading' },
    ],
  },
  {
    title: 'meGroupDevices',
    items: [
      { section: 'devices', label: 'meDevices' },
      { section: 'api-keys', label: 'meKeys' },
    ],
  },
  {
    title: 'meGroupAccount',
    items: [
      { section: 'logins', label: 'meLogins' },
      { section: 'account', label: 'meAccount' },
    ],
  },
] as const

const section = computed(() => String(route.params.section ?? ''))
const view = computed(() => Object.hasOwn(pages, section.value)
  ? pages[section.value as keyof typeof pages].component : MeOverview)
const roles = {
  FILE_DOWNLOAD: 'meRoleDownload', PAGE_STREAMING: 'meRoleStreaming', KOBO_SYNC: 'meRoleKobo', KOREADER_SYNC: 'meRoleKOReader',
} as const
const busy = ref(false)
const error = ref('')
const navigation = ref<HTMLElement>()

function scrollActiveTabIntoView() {
  const side = navigation.value
  const active = side?.querySelector<HTMLElement>('.router-link-exact-active')
  if (side && active && side.scrollWidth > side.clientWidth) {
    active.scrollIntoView({ inline: 'center', block: 'nearest' })
  }
}

onMounted(scrollActiveTabIntoView)
watch(section, () => {
  void nextTick(scrollActiveTabIntoView)
})

async function logout() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await logoutCurrentUser()
  } catch (cause) {
    error.value = describeApiError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="me-room">
    <header class="me-head">
      <h1><RouterLink :to="{ name: 'me', params: { section: '' } }">{{ t('me') }}</RouterLink></h1>
      <p class="who">{{ currentUser?.email }}</p>
      <div class="badges">
        <span class="badge">{{ t(currentUser?.roles.includes('ADMIN') ? 'meRoleAdmin' : 'meRoleUser') }}</span>
        <span v-for="(label, role) in roles" v-show="currentUser?.roles.includes(role)" :key="role" class="badge ok">{{ t(label) }}</span>
        <span v-if="currentUser?.sharedAllLibraries || currentUser?.roles.includes('ADMIN')" class="badge">{{ t('meRoleAllLibraries') }}</span>
      </div>
    </header>
    <div class="me-body">
      <nav ref="navigation" class="side" :aria-label="t('meNavigation')">
        <RouterLink v-if="currentUser?.roles.includes('ADMIN')" to="/admin">{{ t('admin') }}</RouterLink>
        <template v-for="(group, gIdx) in navGroups" :key="gIdx">
          <span v-if="group.title" class="grp">{{ t(group.title) }}</span>
          <RouterLink
            v-for="item in group.items"
            :key="item.section"
            :to="{ name: 'me', params: { section: item.section } }"
          >{{ t(item.label) }}</RouterLink>
        </template>
        <hr>
        <button type="button" :disabled="busy" @click="logout">{{ t('logout') }}</button>
        <p v-if="error" class="me-error" role="alert">{{ error }}</p>
      </nav>
      <component :is="view" />
    </div>
  </div>
</template>
