import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { readFileSync } from 'node:fs'
import { expect, type Browser, type Page } from '@playwright/test'

const root = fileURLToPath(new URL('../../', import.meta.url))
const invite = readFileSync(`${root}deploy/dev/secrets/upload_invite`, 'utf8')

interface Upload { name: string, mimeType: string, buffer: Buffer }
export const picture: Upload = {
  name: 'photo.png', mimeType: 'image/png', buffer: Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64'),
}

export function compose(args: string[]): Buffer {
  return execFileSync('docker', ['compose', '-f', 'compose.dev.yaml', ...args],
    { cwd: root, maxBuffer: 64 * 1024 * 1024 })
}

async function limits(page: Page, limit: string, password: string) {
  await page.getByLabel('觀看限制').selectOption({ label: limit })
  if (password) {
    await page.getByLabel('觀看密碼').selectOption('set')
    await page.getByLabel('密碼（8 到 128 個字元）').fill(password)
  }
}

/** Uploads, takes the link offered right away and leaves the page at the management view. */
export async function owner(page: Page, file: Upload, limit: string, password = ''): Promise<string> {
  await page.goto('/')
  await page.getByLabel('圖片或影片').setInputFiles(file)
  await limits(page, limit, password)
  await page.getByLabel('邀請碼').fill(invite)
  await page.getByLabel('我有權分享').check()
  const button = page.getByRole('button', { name: '上傳檔案' })
  await expect(button).toBeEnabled({ timeout: 20_000 })
  await button.click()
  const url = await page.getByTestId('share-url').textContent({ timeout: 20_000 })
  const credential = (await page.getByTestId('credential').textContent()) ?? ''
  // Personal mode publishes after scanning and re-encoding.
  await expect(page.getByText('可以分享')).toBeVisible({ timeout: 60_000 })
  await page.getByRole('link', { name: '管理內容' }).click()
  await page.getByLabel('管理憑證').fill(credential)
  await page.getByRole('button', { name: '開啟' }).click()
  await expect(page.getByTestId('link')).toHaveCount(1)
  return new URL(url ?? '').pathname
}

export async function createLink(page: Page, limit: string, password = ''): Promise<string> {
  await page.getByRole('button', { name: '新增連結' }).click()
  await limits(page, limit, password)
  await page.getByRole('button', { name: '建立連結' }).click()
  const url = await page.getByTestId('link').last().locator('code').textContent()
  return new URL(url ?? '').pathname
}

export async function visitor(browser: Browser): Promise<Page> {
  return (await browser.newContext()).newPage()
}
