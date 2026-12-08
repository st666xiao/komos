<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { finishedBetween, finishedMonths, type FinishedBook } from '../../api/me'
import { describeApiError } from '../../api/client'
import { listLibraries } from '../../api/libraries'
import { t } from '../../i18n'
import { bookRoute } from '../../lib/catalog'
import { finishYears, monthBounds, monthCounts } from '../../lib/finished-months'

const controller = new AbortController()
onUnmounted(() => controller.abort())

const now = new Date()
const year = ref(now.getFullYear())
const month = ref(now.getMonth())
const months = ref<(number | null)[]>()
const years = ref([year.value])
const books = ref<FinishedBook[]>()
const visible = ref(5)
const libraries = ref(new Map<string, string>())
const error = ref('')
const listError = ref('')
const revision = ref(0)

const total = computed(() => months.value?.reduce<number>((sum, count) => sum + (count ?? 0), 0) ?? 0)
const highest = computed(() => Math.max(1, ...(months.value ?? []).map(count => count ?? 0)))
const count = computed(() => months.value?.[month.value] ?? 0)
const day = new Intl.DateTimeFormat('zh-CN', { month: 'long', day: 'numeric' })

watch([year, revision], async (_, __, onCleanup) => {
  const request = new AbortController()
  onCleanup(() => request.abort())
  error.value = ''
  months.value = undefined
  const wanted = year.value
  try {
    const result = await finishedMonths(monthBounds(wanted), request.signal)
    if (request.signal.aborted) return
    months.value = monthCounts(wanted, result.counts, result.earliest)
    years.value = finishYears(result.earliest)
    if (months.value[month.value] == null) {
      const last = months.value.map(value => value != null).lastIndexOf(true)
      if (last >= 0) month.value = last
    }
  } catch (cause) {
    if (!request.signal.aborted) error.value = describeApiError(cause)
  }
}, { immediate: true })

watch([months, month], async (_, __, onCleanup) => {
  books.value = undefined
  listError.value = ''
  visible.value = 5
  if (!count.value) return
  const request = new AbortController()
  onCleanup(() => request.abort())
  const bounds = monthBounds(year.value)
  try {
    const rows = await finishedBetween(bounds[month.value], bounds[month.value + 1], request.signal)
    if (!request.signal.aborted) books.value = rows
  } catch (cause) {
    if (!request.signal.aborted) listError.value = describeApiError(cause)
  }
})

void listLibraries(controller.signal).then(rows => {
  libraries.value = new Map(rows.map(row => [row.id, row.name]))
}).catch(() => {})
</script>

<template>
  <div class="block">
    <div class="block-head mon-head">
      <h3>{{ t('meMonths') }}</h3>
      <span v-if="months" class="meta">{{ t('meYearTotal', { count: total }) }}</span>
      <select v-model="year" class="g5-sel" :aria-label="t('meYear')">
        <option v-for="value in years" :key="value" :value="value">{{ value }}</option>
      </select>
    </div>
    <p v-if="error" class="me-error" role="alert">{{ error }}
      <button type="button" class="btn sm" @click="revision++">{{ t('readerRetry') }}</button></p>
    <p v-else-if="!months" class="meta" role="status">{{ t('opening') }}</p>
    <template v-else>
      <div class="mon" role="group" :aria-label="t('meMonths')">
        <button v-for="(value, index) in months" :key="index" type="button" :disabled="value == null" :aria-pressed="index === month"
          :aria-label="t('meMonthName', { month: index + 1 }) + ' ' + (value == null ? t('meNoRecord') : t('bookCount', { count: value }))"
          @click="month = index">
          <b>{{ value ?? '—' }}</b><span class="bar"><i :style="{ height: 100 * (value ?? 0) / highest + '%' }" /></span>
          <small>{{ t('meMonthName', { month: index + 1 }) }}</small>
        </button>
      </div>
      <div class="mon-list">
        <div class="mon-title"><b>{{ t('meMonthTitle', { year, month: month + 1, count }) }}</b></div>
        <p v-if="!count" class="meta">{{ t('meMonthEmpty') }}</p>
        <p v-else-if="listError" class="me-error" role="alert">{{ listError }}</p>
        <p v-else-if="!books" class="meta" role="status">{{ t('opening') }}</p>
        <template v-else>
          <table class="tbl">
            <thead><tr><th scope="col">{{ t('meMonthBook') }}</th><th scope="col" class="hide-s">{{ t('libraries') }}</th>
              <th scope="col" class="r">{{ t('meFinishedOn') }}</th></tr></thead>
            <tbody>
              <tr v-for="(book, index) in books.slice(0, visible)" :key="index">
                <td><RouterLink :to="bookRoute(book.bookId)">{{ book.title === book.seriesTitle ? book.title : book.seriesTitle + ' · ' + book.title }}</RouterLink>
                  <span class="meta mobile-only">{{ libraries.get(book.libraryId) }}</span></td>
                <td class="hide-s meta">{{ libraries.get(book.libraryId) }}</td>
                <td class="r meta">{{ day.format(new Date(book.finishedAt)) }}</td>
              </tr>
            </tbody>
          </table>
          <button v-if="books.length > visible" type="button" class="btn sm more" @click="visible = books.length">{{ t('meMore') }}</button>
        </template>
      </div>
    </template>
  </div>
</template>
