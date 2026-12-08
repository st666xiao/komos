<script setup lang="ts">
import { onUnmounted, ref, watch } from 'vue'
import { describeApiError } from '../../api/client'
import { type NovelBook, uploadLocalTxt } from '../../api/novel'

const props = defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
  imported: [book: NovelBook]
}>()

const selectedFile = ref<File | null>(null)
const title = ref('')
const author = ref('')
const uploading = ref(false)
const errorMessage = ref('')
const showEpubHelp = ref(false)
const fileInputRef = ref<HTMLInputElement | null>(null)

function resetForm() {
  selectedFile.value = null
  title.value = ''
  author.value = ''
  errorMessage.value = ''
  showEpubHelp.value = false
  if (fileInputRef.value) fileInputRef.value.value = ''
}

watch(
  () => props.open,
  isOpen => {
    if (isOpen) resetForm()
  },
)

function onKeyDown(event: KeyboardEvent) {
  if (event.key === 'Escape' && props.open && !uploading.value) {
    emit('close')
  }
}

watch(
  () => props.open,
  isOpen => {
    if (isOpen) {
      window.addEventListener('keydown', onKeyDown)
    } else {
      window.removeEventListener('keydown', onKeyDown)
    }
  },
  { immediate: true },
)

onUnmounted(() => {
  window.removeEventListener('keydown', onKeyDown)
})

function onFileChange(event: Event) {
  const input = event.target as HTMLInputElement | null
  const file = input?.files?.[0] ?? null
  selectedFile.value = file
  errorMessage.value = ''
}

function onClose() {
  if (uploading.value) return
  emit('close')
}

async function submit() {
  if (!selectedFile.value || uploading.value) return
  uploading.value = true
  errorMessage.value = ''
  try {
    const res = await uploadLocalTxt(selectedFile.value, {
      title: title.value,
      author: author.value,
    })
    emit('imported', res.book)
    emit('close')
  } catch (error) {
    errorMessage.value = describeApiError(error)
  } finally {
    uploading.value = false
  }
}
</script>

<template>
  <Teleport to="body">
    <div v-if="open" class="novel-scrim novel-scope" @click.self="onClose">
      <div class="novel-dlg" role="dialog" aria-modal="true" aria-labelledby="novel-txt-import-title">
        <h2 id="novel-txt-import-title">导入本地小说</h2>
        <p class="sub">上传 TXT 文件后会自动识别编码（UTF-8 / GBK / GB18030）并切分章节。</p>

        <form @submit.prevent="submit">
          <div class="fld">
            <label for="novel-txt-file">选择 TXT 文件</label>
            <input
              id="novel-txt-file"
              ref="fileInputRef"
              type="file"
              accept=".txt,text/plain"
              @change="onFileChange"
            >
          </div>

          <div class="fld">
            <label for="novel-txt-title">书名（可选）</label>
            <input
              id="novel-txt-title"
              v-model="title"
              type="text"
              placeholder="留空则使用文件名"
            >
          </div>

          <div class="fld">
            <label for="novel-txt-author">作者（可选）</label>
            <input
              id="novel-txt-author"
              v-model="author"
              type="text"
              placeholder="未知"
            >
          </div>

          <div style="margin-top: 8px">
            <button
              type="button"
              class="novel-btn sm ghost"
              :aria-expanded="showEpubHelp"
              @click="showEpubHelp = !showEpubHelp"
            >
              如何导入 EPUB
            </button>
            <div v-if="showEpubHelp" class="novel-note">
              <strong>EPUB 请放进书库目录</strong>
              <div>将 .epub 文件放入已挂载的书库目录后，在书库触发扫描即可收录；收录后会自动出现在小说书架，并用内置 EPUB 阅读器打开。</div>
            </div>
          </div>

          <p v-if="errorMessage" class="novel-note" role="alert">{{ errorMessage }}</p>

          <div class="dfoot">
            <span v-if="selectedFile" class="meta">{{ selectedFile.name }}</span>
            <button type="button" class="novel-btn ghost" :disabled="uploading" @click="onClose">取消</button>
            <button type="submit" class="novel-btn primary" :disabled="!selectedFile || uploading">
              {{ uploading ? '导入中…' : '上传并导入' }}
            </button>
          </div>
        </form>
      </div>
    </div>
  </Teleport>
</template>
