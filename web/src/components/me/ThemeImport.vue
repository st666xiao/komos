<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import {
  ThemeApiError,
  checkThemePack,
  installThemePack,
  type ThemeCheckResult,
  type ThemeInstallResult,
} from '../../api/themes'
import { t } from '../../i18n'
import { buildAiErrorPrompt, buildAiRulesPrompt } from '../../lib/ai-theme-rules'
import { copyText } from '../../lib/clipboard'
import { reloadInstalledThemes } from '../../lib/themes'
import aiThemeRules from '../../themes/ai-theme-rules.txt?raw'

const MAX_UPLOAD_BYTES = 8 * 1024 * 1024

const props = defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
  installed: [result: ThemeInstallResult]
}>()

const dialogEl = ref<HTMLDialogElement>()
const fileInput = ref<HTMLInputElement>()
const closeBtn = ref<HTMLButtonElement>()
const pickBtn = ref<HTMLButtonElement>()
const manualTextarea = ref<HTMLTextAreaElement>()

const step = ref<'pick' | 'confirm' | 'manual'>('pick')
const checking = ref(false)
const installing = ref(false)
const dragOver = ref(false)
const selectedFile = ref<File | null>(null)
const checkResult = ref<ThemeCheckResult | null>(null)
const errorState = ref<{ title: string; items: string[]; copyable: boolean } | null>(null)

const styleWant = ref('')
const rulesCopyMsg = ref('')
const errorCopyMsg = ref('')
const manualView = ref<{ title: string; hint: string; text: string } | null>(null)

let lastFocusedBeforeOpen: HTMLElement | null = null
let activeAbort: AbortController | null = null

function resetState() {
  activeAbort?.abort()
  activeAbort = null
  step.value = 'pick'
  checking.value = false
  installing.value = false
  dragOver.value = false
  selectedFile.value = null
  checkResult.value = null
  errorState.value = null
  styleWant.value = ''
  rulesCopyMsg.value = ''
  errorCopyMsg.value = ''
  manualView.value = null
  if (fileInput.value) {
    fileInput.value.value = ''
  }
}

watch(() => props.open, async isOpen => {
  const dlg = dialogEl.value
  if (!dlg) return
  if (isOpen) {
    lastFocusedBeforeOpen = document.activeElement instanceof HTMLElement ? document.activeElement : null
    resetState()
    if (!dlg.open) dlg.showModal()
    await nextTick()
    ;(pickBtn.value ?? closeBtn.value)?.focus()
  } else {
    activeAbort?.abort()
    if (dlg.open) dlg.close()
    await nextTick()
    lastFocusedBeforeOpen?.focus()
    lastFocusedBeforeOpen = null
  }
})

onUnmounted(() => {
  activeAbort?.abort()
})

function requestClose() {
  if (installing.value) return
  emit('close')
}

function getFocusableElements(root: HTMLElement): HTMLElement[] {
  const nodes = root.querySelectorAll<HTMLElement>(
    'button:not(:disabled), [href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])',
  )
  return Array.from(nodes).filter(el => el.offsetParent !== null || el === document.activeElement)
}

function onDialogKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    requestClose()
    return
  }
  if (event.key !== 'Tab' || !dialogEl.value) return
  const list = getFocusableElements(dialogEl.value)
  if (!list.length) return
  const first = list[0]
  const last = list[list.length - 1]
  if (event.shiftKey) {
    if (document.activeElement === first || !dialogEl.value.contains(document.activeElement)) {
      event.preventDefault()
      last.focus()
    }
  } else if (document.activeElement === last || !dialogEl.value.contains(document.activeElement)) {
    event.preventDefault()
    first.focus()
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function mapFailureTitle(code: string | undefined, status: number): string {
  if (status === 413) return t('appearanceImportFailTooBig')
  switch (code) {
    case 'unsupported_spec':
      return t('appearanceImportFailSpec')
    case 'limit_reached':
      return t('appearanceImportFailLimit')
    case 'version_conflict':
      return t('appearanceImportFailConflict')
    default:
      return t('appearanceImportFailInvalid')
  }
}

function isAiFixableError(err: ThemeApiError, phase: 'check' | 'install'): boolean {
  if (phase !== 'check') return false
  if (err.status === 0 || err.status === 401 || err.status === 403 || err.status >= 500) return false
  if (err.code === 'limit_reached' || err.code === 'version_conflict') return false
  return err.issues.length > 0 || err.status === 400 || err.status === 413 || err.status === 422
}

function buildErrorItems(
  err: unknown,
  phase: 'check' | 'install',
): { title: string; items: string[]; copyable: boolean } {
  if (err instanceof ThemeApiError) {
    const title = mapFailureTitle(err.code, err.status)
    const copyable = isAiFixableError(err, phase)
    if (err.code === 'version_conflict') {
      return { title, items: [t('appearanceImportConflict')], copyable: false }
    }
    if (err.issues.length > 0) {
      return {
        title,
        items: err.issues.map(issue => {
          const prefix = issue.path ? `${issue.path}：` : ''
          const actual = issue.actual ? t('appearanceImportIssueActual', { value: issue.actual }) : ''
          return `${prefix}${issue.expected}${actual}`
        }),
        copyable,
      }
    }
    return {
      title: err.status === 0 ? t('appearanceImportFailNetwork') : title,
      items: [err.serverMessage || describeApiError(err)],
      copyable,
    }
  }
  return {
    title: t('appearanceImportFailCheck'),
    items: [describeApiError(err)],
    copyable: false,
  }
}

async function handleFile(file: File | undefined) {
  if (!file || checking.value || installing.value) return
  errorState.value = null
  errorCopyMsg.value = ''
  selectedFile.value = file

  if (file.size > MAX_UPLOAD_BYTES) {
    errorState.value = {
      title: t('appearanceImportFailTooBig'),
      items: [t('appearanceImportTooBig', { size: formatBytes(file.size) })],
      copyable: true,
    }
    return
  }

  activeAbort?.abort()
  const controller = new AbortController()
  activeAbort = controller
  checking.value = true
  try {
    const result = await checkThemePack(file, controller.signal)
    if (controller.signal.aborted) return
    checkResult.value = result
    step.value = 'confirm'
    await nextTick()
    dialogEl.value?.querySelector<HTMLButtonElement>('.acts .btn.primary')?.focus()
  } catch (err) {
    if (!controller.signal.aborted) {
      errorState.value = buildErrorItems(err, 'check')
      step.value = 'pick'
    }
  } finally {
    if (!controller.signal.aborted) {
      checking.value = false
    }
  }
}

function onFileChange(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  void handleFile(file)
}

function onDrop(event: DragEvent) {
  dragOver.value = false
  const file = event.dataTransfer?.files?.[0]
  void handleFile(file)
}

function backToPick() {
  if (installing.value) return
  step.value = 'pick'
  checkResult.value = null
  errorState.value = null
  errorCopyMsg.value = ''
  void nextTick().then(() => pickBtn.value?.focus())
}

async function openManual(title: string, hint: string, text: string) {
  manualView.value = { title, hint, text }
  step.value = 'manual'
  await nextTick()
  if (manualTextarea.value) {
    manualTextarea.value.focus()
    manualTextarea.value.select()
  }
}

function backFromManual() {
  step.value = 'pick'
  manualView.value = null
  void nextTick().then(() => pickBtn.value?.focus())
}

async function copyRules() {
  rulesCopyMsg.value = ''
  const text = buildAiRulesPrompt(aiThemeRules, styleWant.value)
  const ok = await copyText(text, dialogEl.value)
  if (ok) {
    rulesCopyMsg.value = t('appearanceCopyRulesShortDone')
    return
  }
  await openManual(t('appearanceManualRulesTitle'), t('appearanceManualCopyHint'), text)
}

function viewFullRules() {
  const text = buildAiRulesPrompt(aiThemeRules, styleWant.value)
  void openManual(t('appearanceManualRulesTitle'), t('appearanceManualViewHint'), text)
}

async function copyErrors() {
  if (!errorState.value) return
  errorCopyMsg.value = ''
  const text = buildAiErrorPrompt(errorState.value.items)
  const ok = await copyText(text, dialogEl.value)
  if (ok) {
    errorCopyMsg.value = t('appearanceCopyErrorDone')
    return
  }
  await openManual(t('appearanceManualErrorTitle'), t('appearanceManualCopyHint'), text)
}

const dialogHeading = computed(() => {
  if (step.value === 'manual' && manualView.value) return manualView.value.title
  return t('appearancePackImport')
})

const versionText = computed(() => {
  const res = checkResult.value
  if (!res) return ''
  return res.existingVersion
    ? `${res.existingVersion} → ${res.theme.version}`
    : res.theme.version
})

const buttonLabelMap = {
  ink: 'appearanceButtonInk',
  thin: 'appearanceButtonThin',
  round: 'appearanceButtonRound',
} as const

const densityLabelMap = {
  tight: 'appearanceDensityTight',
  std: 'appearanceDensityStd',
  loose: 'appearanceDensityLoose',
} as const

const changesSummary = computed(() => {
  const res = checkResult.value
  if (!res) return ''
  const parts: string[] = [t('appearancePackColorsFeature')]
  if (res.theme.button) {
    parts.push(`${t('appearanceFieldButton')}（${t(buttonLabelMap[res.theme.button])}）`)
  }
  if (res.theme.density) {
    parts.push(`${t('appearanceFieldDensity')}（${t(densityLabelMap[res.theme.density])}）`)
  }
  if (res.images.length > 0) {
    parts.push(t('appearancePackBgCount', { count: res.images.length }))
  }
  return parts.join('、')
})

const actionHint = computed(() => {
  const res = checkResult.value
  if (!res) return ''
  const existing = res.existingVersion ?? ''
  switch (res.action) {
    case 'replace':
      return t('appearanceImportInfoReplace', { version: existing })
    case 'reinstall':
      return t('appearanceImportInfoReinstall', { version: existing })
    case 'downgrade':
      return t('appearanceImportInfoDowngrade', { version: existing })
    default:
      return t('appearanceImportInfoInstall')
  }
})

const submitLabel = computed(() => {
  const res = checkResult.value
  if (!res) return t('appearanceImportSubmitInstall')
  switch (res.action) {
    case 'replace':
      return t('appearanceImportSubmitReplace')
    case 'reinstall':
      return t('appearanceImportSubmitReinstall')
    case 'downgrade':
      return t('appearanceImportSubmitDowngrade')
    default:
      return t('appearanceImportSubmitInstall')
  }
})

async function confirmInstall() {
  if (!selectedFile.value || !checkResult.value || installing.value) return
  errorState.value = null
  errorCopyMsg.value = ''
  installing.value = true
  const controller = new AbortController()
  activeAbort = controller
  try {
    // 装包请求必带 expectedVersion；existingVersion 为 null 时传空串
    const expectedVersion = checkResult.value.existingVersion ?? ''
    const result = await installThemePack(selectedFile.value, expectedVersion, controller.signal)
    if (controller.signal.aborted) return
    await reloadInstalledThemes()
    emit('installed', result)
  } catch (err) {
    if (!controller.signal.aborted) {
      errorState.value = buildErrorItems(err, 'install')
    }
  } finally {
    if (!controller.signal.aborted) {
      installing.value = false
    }
  }
}
</script>

<template>
  <dialog
    ref="dialogEl"
    class="dlg"
    aria-labelledby="theme-import-title"
    @cancel.prevent="requestClose"
    @keydown="onDialogKeydown"
  >
    <header>
      <h3 id="theme-import-title">{{ dialogHeading }}</h3>
      <button
        ref="closeBtn"
        type="button"
        :aria-label="t('appearanceClose')"
        :disabled="installing"
        @click="requestClose"
      >×</button>
    </header>
    <div class="bd">
      <template v-if="step === 'manual' && manualView">
        <p>{{ manualView.hint }}</p>
        <textarea
          ref="manualTextarea"
          readonly
          :value="manualView.text"
          :aria-label="manualView.title"
        />
        <div class="acts">
          <button type="button" class="btn sm" @click="backFromManual">{{ t('appearanceManualBack') }}</button>
        </div>
      </template>

      <template v-else>
        <div v-if="errorState" class="fail" role="alert">
          <b>{{ t('appearanceImportFailPrefix', { title: errorState.title }) }}</b>
          <ul>
            <li v-for="(item, idx) in errorState.items" :key="idx">{{ item }}</li>
          </ul>
        </div>
        <div
          v-if="errorState && errorState.copyable"
          class="acts"
          style="justify-content:flex-start;align-items:center"
        >
          <button type="button" class="btn sm primary" @click="copyErrors">
            {{ t('appearanceCopyErrorAi') }}
          </button>
          <span class="okmsg" :role="errorCopyMsg ? 'status' : undefined">{{ errorCopyMsg }}</span>
        </div>

        <template v-if="step === 'pick'">
          <div
            class="drop"
            :class="{ dragover: dragOver }"
            @dragover.prevent="dragOver = true"
            @dragleave="dragOver = false"
            @drop.prevent="onDrop"
          >
            <span>{{ t('appearanceImportDrop') }}</span>
            <input
              ref="fileInput"
              type="file"
              accept=".json,.zip,application/json,application/zip"
              hidden
              @change="onFileChange"
            >
            <button
              ref="pickBtn"
              type="button"
              class="btn sm"
              :disabled="checking"
              @click="fileInput?.click()"
            >{{ checking ? t('appearanceImportChecking') : t('appearanceImportPick') }}</button>
          </div>
          <p class="hint">{{ t('appearanceImportHint') }}</p>

          <div class="ai">
            <b>{{ t('appearanceAiMakeTitle') }}</b>
            <p>{{ t('appearanceAiMakeDesc') }}</p>
            <input
              v-model="styleWant"
              maxlength="100"
              :placeholder="t('appearanceAiWantPlaceholder')"
              :aria-label="t('appearanceAiWantLabel')"
            >
            <div class="row">
              <button
                type="button"
                class="btn sm"
                :class="{ primary: !errorState }"
                @click="copyRules"
              >{{ t('appearanceCopyRulesAi') }}</button>
              <button type="button" class="lnk" @click="viewFullRules">{{ t('appearanceAiViewFull') }}</button>
              <span class="okmsg" :role="rulesCopyMsg ? 'status' : undefined">{{ rulesCopyMsg }}</span>
            </div>
          </div>
        </template>

        <template v-else-if="checkResult">
          <dl>
            <dt>{{ t('appearanceImportFieldName') }}</dt>
            <dd>{{ checkResult.theme.name }}</dd>
            <dt>{{ t('appearanceImportFieldVersion') }}</dt>
            <dd>{{ versionText }}</dd>
            <template v-if="checkResult.theme.author">
              <dt>{{ t('appearanceImportFieldAuthor') }}</dt>
              <dd>{{ checkResult.theme.author }}</dd>
            </template>
            <dt>{{ t('appearanceImportFieldChanges') }}</dt>
            <dd>{{ changesSummary }}</dd>
            <dt>{{ t('appearanceImportFieldSize') }}</dt>
            <dd>{{ selectedFile ? formatBytes(selectedFile.size) : '' }}</dd>
          </dl>
          <p class="info">{{ actionHint }}</p>
          <p v-if="checkResult.ignoredFields.length" class="info">
            {{ t('appearanceImportIgnoredNote', { fields: checkResult.ignoredFields.join('、') }) }}
          </p>
          <div class="acts">
            <button type="button" class="btn ghost" :disabled="installing" @click="backToPick">
              {{ t('appearanceImportBack') }}
            </button>
            <button type="button" class="btn primary" :disabled="installing" @click="confirmInstall">
              {{ installing ? t('appearanceImportInstalling') : submitLabel }}
            </button>
          </div>
        </template>
      </template>
    </div>
  </dialog>
</template>
