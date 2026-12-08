import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createMemoryHistory, createRouter } from 'vue-router'
import { legacyRedirects } from './legacy-redirects.ts'

const Stub = { template: '<div />' }
const overviewSections = [
  'keep_reading', 'on_deck', 'recently_released_books', 'recently_added_books',
  'recently_added_series', 'recently_updated_series', 'recently_read_books',
]

for (const section of overviewSections) {
  test(`#1 旧书库分类 ${section} 保留书库、查询和锚点`, async () => {
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/', name: 'home', component: Stub },
        { path: '/libraries/:id', name: 'library', component: Stub },
        ...legacyRedirects,
        { path: '/:pathMatch(.*)*', redirect: { name: 'home' } },
      ],
    })

    await router.push(`/libraries/L1/overview/${section}?page=2#entries`)
    assert.equal(router.currentRoute.value.fullPath, '/libraries/L1?page=2#entries')
  })
}
