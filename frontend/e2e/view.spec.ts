import { expect, test } from '@playwright/test'
import { createLink, owner, picture, visitor } from './helpers.js'

test.describe.configure({ timeout: 90_000 })

test('a burning link shows its content once and ends on time', async ({ page, browser }) => {
  const path = await owner(page, picture, '看一次，5 秒後焚毀', 'open sesame')
  const viewer = await visitor(browser)
  const streams: string[] = []
  viewer.on('request', (request) => { if (request.url().includes('/stream')) streams.push(request.url()) })
  await viewer.goto(path)
  await viewer.reload()
  await expect(viewer.getByRole('button', { name: '開始觀看' })).toBeVisible()
  // Nothing is loaded before the explicit start.
  expect(streams).toEqual([])
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  await viewer.getByLabel('觀看密碼').fill('wrong password')
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  await expect(viewer.getByRole('alert')).toContainText('密碼不正確')
  await viewer.getByLabel('觀看密碼').fill('open sesame')
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  const image = viewer.getByAltText('分享的圖片')
  await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBe(1)
  await expect(viewer.getByTestId('watermark')).toContainText(/V-[0-9A-F]{8}/)

  // Reloading continues the same countdown.
  await viewer.reload()
  await expect(viewer.getByTestId('remaining')).toBeVisible()
  const second = await visitor(browser)
  await second.goto(path)
  await expect(second.getByRole('heading', { name: '連結無法使用' })).toBeVisible()
  await expect(viewer.getByRole('heading', { name: '觀看已結束' })).toBeVisible({ timeout: 6000 })
  await expect(image).toHaveCount(0)
  await viewer.reload()
  await expect(viewer.getByRole('heading', { name: '觀看已結束' })).toBeVisible()

  if (process.env.E2E_WORKER) {
    // The uploader comes back and still sees that it was opened.
    await page.goto('/')
    await page.getByRole('button', { name: /^photo\.png/ }).click()
    await expect(page.getByRole('status')).toContainText('已焚毀')
    await expect(page.getByTestId('visit')).toHaveCount(1)
    await page.getByRole('button', { name: '再傳一個' }).click()
    await page.getByRole('button', { name: '清除紀錄' }).click()
    await expect(page.getByText('最近上傳')).toHaveCount(0)
  }

  await viewer.getByRole('link', { name: '檢舉' }).click()
  await expect(viewer.getByLabel('分享網址')).toHaveValue(new RegExp(`${path}$`))
})

test('the countdown waits until the content is visible', async ({ page, browser }) => {
  test.skip(!process.env.E2E_WORKER, 'only the Cloudflare version waits')
  const path = await owner(page, picture, '看一次，3 秒後焚毀')
  const viewer = await visitor(browser)
  // Slower than the whole countdown.
  await viewer.route('**/stream*', async (route) => {
    await new Promise((done) => setTimeout(done, 4000))
    await route.continue()
  })
  await viewer.goto(path)
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  await expect(viewer.getByTestId('remaining')).toHaveText('3 秒')
  const image = viewer.getByAltText('分享的圖片')
  await expect(image).toBeVisible({ timeout: 10_000 })
  const shown = Date.now()
  await expect(image).toHaveCount(0, { timeout: 6000 })
  expect(Date.now() - shown).toBeGreaterThan(2500)
  expect(Date.now() - shown).toBeLessThan(4500)
  await expect(viewer.getByRole('heading', { name: '觀看已結束' })).toBeVisible()
})

test('revoking a link interrupts the viewer, and a new link works', async ({ page, browser }) => {
  const path = await owner(page, picture, '不限次數')
  const viewer = await visitor(browser)
  await viewer.goto(path)
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  await expect(viewer.getByTestId('remaining')).toContainText('分')
  await page.getByRole('button', { name: '重新整理' }).click()
  await expect(page.getByTestId('link')).toContainText('已觀看 1 次')

  await page.getByRole('button', { name: '停用', exact: true }).click()
  await page.getByRole('button', { name: '停用連結' }).click()
  await expect(page.getByTestId('link')).toContainText('已停用')
  await viewer.reload()
  await expect(viewer.getByRole('heading', { name: '觀看已結束' })).toBeVisible()

  const next = await createLink(page, '限制次數', '', true)
  await viewer.goto(next)
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  await expect(viewer.getByAltText('分享的圖片')).toBeVisible()
  const [saved] = await Promise.all([viewer.waitForEvent('download'), viewer.getByRole('link', { name: '下載' }).click()])
  expect(await saved.failure()).toBe(null)
})
