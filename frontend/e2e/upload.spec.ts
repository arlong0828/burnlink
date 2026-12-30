import { readFileSync } from 'node:fs'
import { expect, test, type Page } from '@playwright/test'

const invite = readFileSync(new URL('../../deploy/dev/secrets/upload_invite', import.meta.url), 'utf8')
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')

async function fillFields(page: Page, size?: number) {
  await page.getByLabel('圖片或影片').setInputFiles({
    name: 'photo.png', mimeType: 'image/png', buffer: size ? Buffer.alloc(size, 1) : png,
  })
  await page.getByLabel('邀請碼').fill(invite)
  await page.getByLabel('我有權分享').check()
}
async function fill(page: Page, size?: number) {
  await page.goto('/')
  await fillFields(page, size)
  // Enabled once Cloudflare's testing widget has answered.
  await expect(page.getByRole('button', { name: '上傳', exact: true })).toBeEnabled({ timeout: 20_000 })
}

test('uploads, then manages and deletes on the same page', async ({ page }) => {
  const problems: string[] = []
  page.on('console', (message) => {
    // The Cloudflare frame reports about itself; only this site's policy matters here.
    if (message.type() === 'error' && message.location().url.startsWith('http://localhost')) problems.push(message.text())
  })
  await fill(page)
  const initialized = page.waitForResponse('**/uploads/init')
  await page.getByRole('button', { name: '上傳', exact: true }).click()
  await expect(page.getByTestId('share-url')).toBeVisible({ timeout: 20_000 })
  const preview = page.getByAltText('上傳的圖片')
  await expect.poll(() => preview.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBe(1)
  const credential: string = (await (await initialized).json()).data.management_credential
  expect(credential).toMatch(/^[\w-]{43}$/)
  await expect(page.getByTestId('share-url')).toHaveText(/\/(s\/[\w-]{22}|[\w-]{6})$/)

  // The credential is remembered for coming back, and stays out of everything else.
  const stores = await page.evaluate(() =>
    JSON.stringify([location.href, document.cookie, { ...sessionStorage }, history.state]))
  expect(stores).not.toContain(credential)
  const cookies = (await page.context().cookies()).filter((cookie) => cookie.name.startsWith('__Host-sl_'))
  expect(cookies).toHaveLength(2)
  for (const cookie of cookies) expect(cookie).toMatchObject({ httpOnly: true, secure: true, sameSite: 'Strict', path: '/' })

  await page.reload()
  const entry = page.getByRole('button', { name: /^photo\.png/ })
  await expect.poll(() => entry.locator('img').evaluate((element: HTMLImageElement) => element.naturalWidth)).toBe(1)
  await entry.click()
  await expect(page.getByAltText('上傳內容的縮圖')).toBeVisible()
  await page.getByRole('button', { name: '修改' }).click()
  await page.getByLabel('允許對方下載').check()
  // The access to manage has run out meanwhile and is renewed without asking.
  await page.context().clearCookies({ name: '__Host-sl_manage' })
  await page.getByRole('button', { name: '儲存變更' }).click()
  await expect(page.getByRole('button', { name: '修改' })).toBeVisible()
  await page.getByRole('button', { name: '新增連結' }).click()
  await page.getByRole('button', { name: '建立連結' }).click()
  await expect(page.getByTestId('link')).toHaveCount(2)
  await page.getByRole('button', { name: '刪除' }).click()
  await page.getByRole('button', { name: '刪除內容' }).click()
  await expect(page.getByRole('status')).toContainText('內容已刪除')
  await expect(page.getByTestId('link')).toHaveCount(0)
  // The refused request before the renewal is the only expected error.
  expect(problems.filter((text) => !text.includes('401'))).toEqual([])
  await page.getByRole('button', { name: '再傳一個' }).click()
  await expect(page.getByText('最近上傳')).toHaveCount(0)
  await page.goto('/manage')
  await expect(page).toHaveURL(/\/$/)
})

test('a link that could not be created can be requested again', async ({ page }) => {
  await fill(page)
  await page.route('**/api/v1/media/*/links', (route) => route.abort(), { times: 1 })
  await page.getByRole('button', { name: '上傳', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('連不上伺服器', { timeout: 20_000 })
  await page.getByRole('button', { name: '重新建立連結' }).click()
  const url = await page.getByTestId('share-url').textContent()
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  await page.getByRole('button', { name: '複製連結' }).click()
  await expect(page.getByRole('button', { name: '已複製' })).toBeVisible()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`http://${url}`)
  await page.getByRole('button', { name: '再傳一個' }).click()
  await expect(page.getByRole('button', { name: '上傳', exact: true })).toBeVisible()
  await expect(page.getByTestId('share-url')).toHaveCount(0)
})

test('cancelling an upload returns to a usable form', async ({ page }) => {
  await fill(page, 15_000_000)
  const devtools = await page.context().newCDPSession(page)
  await devtools.send('Network.enable')
  await devtools.send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: 1_000_000 })
  const cancelled = page.waitForResponse((response) => response.request().method() === 'DELETE')
  await page.getByRole('button', { name: '上傳', exact: true }).click()
  await expect(page.getByRole('progressbar')).toBeVisible()
  await page.waitForTimeout(1000)
  await page.getByRole('button', { name: '取消上傳' }).click()
  expect((await cancelled).status()).toBe(202)
  await expect(page.getByRole('button', { name: '上傳', exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('offers to load a challenge again that never appeared', async ({ page }) => {
  // The first script never answers.
  await page.route('**/turnstile/v0/api.js*', () => undefined, { times: 1 })
  // The unfinished script also keeps the load event waiting.
  await page.goto('/', { waitUntil: 'commit' })
  await expect(page.getByText('人機驗證載入中')).toBeVisible()
  await expect(page.getByRole('alert')).toContainText('人機驗證沒有載入', { timeout: 15_000 })
  await page.getByRole('button', { name: '重新載入' }).click()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await fillFields(page)
  await expect(page.getByRole('button', { name: '上傳', exact: true })).toBeEnabled({ timeout: 20_000 })
})

test('states the terms before uploading', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByLabel('沒有未經同意的私密影像')).not.toBeChecked()
  const [terms] = await Promise.all([page.waitForEvent('popup'), page.getByRole('link', { name: '使用須知' }).click()])
  await expect(terms.getByRole('heading', { name: '使用須知' })).toBeVisible()
})

test('explains refused files and invites', async ({ page }) => {
  await page.goto('/')
  await page.getByLabel('圖片或影片').setInputFiles({ name: 'page.svg', mimeType: 'image/svg+xml', buffer: png })
  await expect(page.getByRole('alert')).toContainText('不支援這種檔案格式')
  await fill(page)
  await page.getByLabel('邀請碼').fill('wrong')
  await page.getByRole('button', { name: '上傳', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('邀請碼不正確')
})
