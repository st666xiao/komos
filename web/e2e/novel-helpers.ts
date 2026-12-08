import { expect, type APIRequestContext, type Page } from '@playwright/test'

export const novelAdminEmail = 'novel-admin@example.test'
export const novelReaderEmail = 'novel-reader@example.test'
export const novelPassword = 'Fixture-only-password-42'

export function basicAuthHeader(email = novelAdminEmail) {
  return {
    Authorization: 'Basic ' + Buffer.from(`${email}:${novelPassword}`).toString('base64'),
  }
}

export async function claimAndSeedNovelUsers(request: APIRequestContext, serverUrl: string) {
  const claim = await request.post(serverUrl + '/api/v1/claim', {
    headers: { 'X-Komga-Email': novelAdminEmail, 'X-Komga-Password': novelPassword },
  })
  expect(claim.ok()).toBe(true)

  const userRes = await request.post(serverUrl + '/api/v2/users', {
    headers: basicAuthHeader(novelAdminEmail),
    data: { email: novelReaderEmail, password: novelPassword, roles: ['PAGE_STREAMING', 'FILE_DOWNLOAD'] },
  })
  expect(userRes.ok()).toBe(true)
}

export async function loginViaUi(page: Page, serverUrl: string, email = novelAdminEmail) {
  await page.goto(serverUrl + '/login')
  await page.getByRole('textbox', { name: '邮箱' }).fill(email)
  await page.getByLabel('密码', { exact: true }).fill(novelPassword)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page).toHaveURL(serverUrl + '/')
}

export async function attachNovelErrorMonitors(page: Page) {
  const consoleErrors: string[] = []
  const pageErrors: string[] = []
  page.on('console', msg => {
    if (msg.type() === 'error') {
      consoleErrors.push(`${msg.text()} (${msg.location().url})`)
    }
  })
  page.on('pageerror', err => pageErrors.push(err.message))
  await page.route('**/api/ext/display-titles', route => route.fulfill({ json: { books: {}, series: {} } }))
  await page.route('**/api/ext/ratings', route => route.fulfill({ json: {} }))
  return { consoleErrors, pageErrors }
}

export async function importSourcesViaApi(
  request: APIRequestContext,
  serverUrl: string,
  sources: Record<string, unknown>[],
) {
  const res = await request.post(serverUrl + '/api/rr/v1/novel/sources/import/confirm', {
    headers: basicAuthHeader(novelAdminEmail),
    data: {
      json: JSON.stringify(sources),
      duplicateStrategy: 'overwrite',
      testAfterImport: false,
    },
  })
  expect(res.ok(), `import sources failed: ${res.status()}`).toBe(true)
  return res.json() as Promise<{ imported: number; sources: Array<{ id: string; name: string; sourceUrl: string }> }>
}

export async function addNovelBookViaApi(
  request: APIRequestContext,
  serverUrl: string,
  body: { sourceUrl: string; bookUrl: string; name?: string; author?: string },
) {
  const res = await request.post(serverUrl + '/api/rr/v1/novel/shelf', {
    headers: basicAuthHeader(novelAdminEmail),
    data: body,
  })
  expect(res.ok(), `add book failed: ${res.status()}`).toBe(true)
  const payload = await res.json() as { book: { id: string; title: string; sourceName: string } }
  return payload.book
}
