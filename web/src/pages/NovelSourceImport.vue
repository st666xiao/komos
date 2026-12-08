<script setup lang="ts">
import { computed, onUnmounted, reactive, ref } from 'vue'
import { RouterLink, useRouter } from 'vue-router'
import { describeApiError } from '../api/client'
import {
  confirmNovelImport,
  previewNovelImport,
  type NovelImportPreviewItem,
  type NovelImportPreviewResponse,
} from '../api/novel'
import NovelSubnav from '../components/novel/NovelSubnav.vue'
import { classifyPreviewIssues } from '../lib/novel'

type IssueKey = 'needLogin' | 'needBrowser' | 'missingApis' | 'invalid' | 'duplicates'

const router = useRouter()

const rawInput = ref('')
const selectedFile = ref<File | null>(null)
const fileInput = ref<HTMLInputElement | null>(null)
const dragOver = ref(false)

const checking = ref(false)
const importing = ref(false)
const checkError = ref('')
const importError = ref('')

const preview = ref<NovelImportPreviewResponse | null>(null)
const importGroup = ref('')
const duplicateStrategy = ref<'overwrite' | 'keep_existing'>('overwrite')
const testAfterImport = ref(true)

const expanded = reactive<Record<IssueKey, boolean>>({
  needLogin: false,
  needBrowser: false,
  missingApis: false,
  invalid: false,
  duplicates: false,
})

let previewController: AbortController | null = null

onUnmounted(() => {
  previewController?.abort()
})

const canCheck = computed(() => Boolean(selectedFile.value || rawInput.value.trim()))

const importableCount = computed(() => {
  if (!preview.value) return 0
  return preview.value.counts.ready + preview.value.counts.limited
})

const issueGroups = computed(() => {
  if (!preview.value) return null
  return classifyPreviewIssues(preview.value.items)
})

interface IssueCardDef {
  key: IssueKey
  toneClass: '' | 'bad' | 'ok'
  title: string
  hint: string
  items: NovelImportPreviewItem[]
}

const issueCards = computed<IssueCardDef[]>(() => {
  if (!issueGroups.value) return []
  const { needLogin, needBrowser, missingApis, invalid, duplicates } = issueGroups.value
  const cards: IssueCardDef[] = []
  if (needLogin.length > 0) {
    cards.push({
      key: 'needLogin',
      toneClass: '',
      title: `${needLogin.length} 个要登录`,
      hint: '导入后在书源页登录，登录前不参与搜索。',
      items: needLogin,
    })
  }
  if (needBrowser.length > 0) {
    cards.push({
      key: 'needBrowser',
      toneClass: '',
      title: `${needBrowser.length} 个要浏览器渲染`,
      hint: '先导入但停用（暂不支持无头浏览器渲染）。',
      items: needBrowser,
    })
  }
  if (missingApis.length > 0) {
    cards.push({
      key: 'missingApis',
      toneClass: '',
      title: `${missingApis.length} 个用到没有的函数`,
      hint: '能导入，但部分规则可能无法正常解析。',
      items: missingApis,
    })
  }
  if (invalid.length > 0) {
    cards.push({
      key: 'invalid',
      toneClass: 'bad',
      title: `${invalid.length} 个格式错误`,
      hint: '规则字段或结构无法识别，不会导入。',
      items: invalid,
    })
  }
  if (duplicates.length > 0) {
    cards.push({
      key: 'duplicates',
      toneClass: 'ok',
      title: `${duplicates.length} 个和已有书源重复`,
      hint: '按书源地址判断；可在右侧选择覆盖或保留旧的。',
      items: duplicates,
    })
  }
  return cards
})

function resetExpand() {
  expanded.needLogin = false
  expanded.needBrowser = false
  expanded.missingApis = false
  expanded.invalid = false
  expanded.duplicates = false
}

function toggleExpand(key: IssueKey) {
  expanded[key] = !expanded[key]
}

function triggerFilePick() {
  fileInput.value?.click()
}

function clearFile() {
  selectedFile.value = null
  if (fileInput.value) fileInput.value.value = ''
  preview.value = null
}

function handleFileChange(event: Event) {
  const input = event.target as HTMLInputElement | null
  const file = input?.files?.[0] ?? null
  if (!file) return
  selectedFile.value = file
  preview.value = null
  checkError.value = ''
}

function handleDrop(event: DragEvent) {
  dragOver.value = false
  const file = event.dataTransfer?.files?.[0]
  if (file) {
    selectedFile.value = file
    preview.value = null
    checkError.value = ''
    return
  }
  const droppedText = event.dataTransfer?.getData('text/plain')
  if (droppedText) {
    selectedFile.value = null
    rawInput.value = droppedText
    preview.value = null
    checkError.value = ''
  }
}

function onTextareaInput() {
  if (selectedFile.value) {
    selectedFile.value = null
    if (fileInput.value) fileInput.value.value = ''
  }
  preview.value = null
}

async function handleCheck() {
  if (checking.value || !canCheck.value) return
  previewController?.abort()
  const controller = new AbortController()
  previewController = controller

  checking.value = true
  checkError.value = ''
  importError.value = ''
  resetExpand()

  try {
    let payload: { json?: string; url?: string; file?: File }
    if (selectedFile.value) {
      payload = { file: selectedFile.value }
    } else {
      const trimmed = rawInput.value.trim()
      const isSingleLineUrl =
        !trimmed.includes('\n') &&
        (trimmed.startsWith('http://') || trimmed.startsWith('https://'))
      payload = isSingleLineUrl ? { url: trimmed } : { json: trimmed }
    }

    const res = await previewNovelImport(payload, controller.signal)
    if (controller.signal.aborted) return
    preview.value = res
  } catch (err) {
    if (controller.signal.aborted) return
    preview.value = null
    checkError.value = describeApiError(err)
  } finally {
    if (previewController === controller) {
      previewController = null
    }
    if (!controller.signal.aborted) {
      checking.value = false
    }
  }
}

function itemDetailText(item: NovelImportPreviewItem, key: IssueKey): string {
  const name = item.name?.trim() || '未命名书源'
  const url = item.sourceUrl?.trim() || ''
  if (key === 'invalid' && item.importError) {
    return `${name}${url ? ` (${url})` : ''} — ${item.importError}`
  }
  if (key === 'missingApis' && item.missingJavaApis.length > 0) {
    return `${name}${url ? ` (${url})` : ''} — 缺少: ${item.missingJavaApis.join(', ')}`
  }
  return url ? `${name} · ${url}` : name
}

async function handleConfirm() {
  if (!preview.value || importing.value || importableCount.value === 0) return
  importing.value = true
  importError.value = ''
  try {
    const res = await confirmNovelImport({
      previewId: preview.value.previewId,
      group: importGroup.value.trim() || undefined,
      duplicateStrategy: duplicateStrategy.value,
      testAfterImport: testAfterImport.value,
    })
    const ids = res.sources.map(s => s.id).filter(Boolean)
    await router.push({
      name: 'novel-sources',
      query: ids.length > 0 ? { highlight: ids.join(',') } : undefined,
    })
  } catch (err) {
    importError.value = describeApiError(err)
  } finally {
    importing.value = false
  }
}
</script>

<template>
  <section class="novel-import-page novel-scope">
    <NovelSubnav />

    <div class="novel-crumb">
      <RouterLink :to="{ name: 'novel-shelf' }">小说</RouterLink>
      <span>/</span>
      <RouterLink :to="{ name: 'novel-sources' }">书源</RouterLink>
      <span>/</span>
      <span>导入</span>
    </div>

    <div class="import-banner" role="note">
      <strong>安全提示：</strong>书源能访问任意网站，只导入你信任的来源
    </div>

    <div class="imp">
      <section>
        <div
          class="drop"
          :class="{ over: dragOver }"
          @dragover.prevent="dragOver = true"
          @dragleave.prevent="dragOver = false"
          @drop.prevent="handleDrop"
        >
          <p>
            <b>把书源 JSON 文件拖到这里</b>，或粘贴链接 / JSON
          </p>

          <div class="drop-file-row">
            <input
              ref="fileInput"
              type="file"
              accept=".json,application/json"
              class="sr-only"
              @change="handleFileChange"
            >
            <button type="button" class="novel-btn sm ghost" @click="triggerFilePick">
              选择 JSON 文件
            </button>
            <span v-if="selectedFile" class="meta">
              已选文件：{{ selectedFile.name }}
              <button type="button" class="clear-file-btn" @click="clearFile">清除</button>
            </span>
          </div>

          <textarea
            v-model="rawInput"
            placeholder='https://… 或 [{ "bookSourceUrl": … }]'
            aria-label="书源链接或 JSON"
            @input="onTextareaInput"
          />

          <div class="drop-actions">
            <button
              type="button"
              class="novel-btn primary"
              :disabled="checking || !canCheck"
              @click="handleCheck"
            >
              {{ checking ? '检查中…' : '检查书源' }}
            </button>
          </div>
        </div>

        <p v-if="checkError" class="imp-err" role="alert">{{ checkError }}</p>

        <template v-if="preview">
          <div class="sum">
            <div class="ok">
              <b>{{ preview.counts.ready }}</b>
              <span>可以直接用</span>
            </div>
            <div class="warn">
              <b>{{ preview.counts.limited }}</b>
              <span>能导入，有限制</span>
            </div>
            <div class="bad">
              <b>{{ preview.counts.invalid }}</b>
              <span>导入不了</span>
            </div>
          </div>

          <div
            v-for="card in issueCards"
            :key="card.key"
            class="why"
            :class="card.toneClass"
          >
            <button
              type="button"
              class="why-toggle"
              :aria-expanded="expanded[card.key]"
              @click="toggleExpand(card.key)"
            >
              <span>{{ card.title }}</span>
              <span class="meta">{{ expanded[card.key] ? '收起' : '查看明细' }}</span>
            </button>
            <p class="why-hint">{{ card.hint }}</p>
            <ul v-if="expanded[card.key]" class="why-list">
              <li v-for="item in card.items" :key="`${card.key}-${item.index}`">
                {{ itemDetailText(item, card.key) }}
              </li>
            </ul>
          </div>
        </template>
      </section>

      <aside>
        <div class="novel-sec-head" style="margin-top: 0">
          <h2>导入设置</h2>
        </div>

        <div class="fld">
          <label for="import-group">放进分组</label>
          <input
            id="import-group"
            v-model="importGroup"
            type="text"
            placeholder="留空则保留书源原分组"
          >
        </div>

        <div class="fld">
          <label>重复的书源</label>
          <div class="novel-seg" role="group" aria-label="重复的书源处理方式">
            <button
              type="button"
              :aria-pressed="duplicateStrategy === 'overwrite'"
              @click="duplicateStrategy = 'overwrite'"
            >
              新的覆盖旧的
            </button>
            <button
              type="button"
              :aria-pressed="duplicateStrategy === 'keep_existing'"
              @click="duplicateStrategy = 'keep_existing'"
            >
              都保留旧的
            </button>
          </div>
        </div>

        <div class="fld">
          <label>导入后</label>
          <div class="novel-seg" role="group" aria-label="导入后操作">
            <button
              type="button"
              :aria-pressed="testAfterImport === true"
              @click="testAfterImport = true"
            >
              马上测一遍
            </button>
            <button
              type="button"
              :aria-pressed="testAfterImport === false"
              @click="testAfterImport = false"
            >
              先不测
            </button>
          </div>
        </div>

        <p v-if="importError" class="imp-err" role="alert">{{ importError }}</p>

        <div class="dfoot">
          <button
            type="button"
            class="novel-btn ghost"
            :disabled="importing"
            @click="router.push({ name: 'novel-sources' })"
          >
            取消
          </button>
          <button
            type="button"
            class="novel-btn primary"
            :disabled="importing || !preview || importableCount === 0"
            @click="handleConfirm"
          >
            {{ importing ? '导入中…' : `导入 ${importableCount} 个` }}
          </button>
        </div>

        <p class="novel-note">
          检查是离线的，不会请求任何书站。
          <br>
          只认 Legado 的书源 JSON 格式；带 <code>bookSourceUrl</code> 的对象都算书源。
        </p>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.import-banner {
  padding: 10px 14px;
  border-left: 3px solid var(--hanko);
  background: var(--raised);
  font-size: 13px;
  margin-bottom: 14px;
}

.drop-file-row {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  flex-wrap: wrap;
  margin-top: 10px;
}

.clear-file-btn {
  margin-left: 6px;
  color: var(--hanko);
  text-decoration: underline;
}

.drop-actions {
  display: flex;
  justify-content: flex-end;
  margin-top: 10px;
}

.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  margin: -1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  border: 0;
}

.why-hint {
  margin-top: 4px;
  color: var(--dim);
  font-size: 12px;
}

.why-list {
  list-style: none;
  padding-left: 0;
}

.imp-err {
  margin-top: 12px;
  padding: 8px 10px;
  border-left: 3px solid var(--hanko);
  background: var(--raised);
  color: var(--hanko);
  font-size: 12px;
}
</style>
