import { expect, test } from '@playwright/test'
import { picture } from './helpers.js'

// The page comes from the stack; its answers are fixed, because signing in needs an identity
// provider. The API itself is covered by the integration tests.
const media = {
  media_id: '3f0a4a52-0000-4000-8000-000000000001', kind: 'image', status: 'review', moderation_status: 'review_required',
  deletion_status: 'active', decision_reason: null, bytes: 70, created_at: '2026-12-24T08:00:00Z', expires_at: '2026-12-25T08:00:00Z',
  version: 4, open_reports: 1, held: false, restricted: false, has_preview: true,
}
const report = {
  report_id: '3f0a4a52-0000-4000-8000-000000000002', media_id: media.media_id, category: 'nonconsensual',
  description: '<img src=x onerror=alert(1)>', status: 'new', created_at: '2026-12-24T09:00:00Z', resolved_at: null, version: 1,
}

test('a reviewer follows a report to its content and approves it', async ({ page }) => {
  const sent: { headers: Record<string, string>, body: unknown }[] = []
  let signedIn = false
  await page.route('**/api/v1/admin/**', async (route) => {
    const path = new URL(route.request().url()).pathname.replace('/api/v1/admin', '')
    const answer = (data: unknown) => route.fulfill({ json: { data, request_id: 'r' } })
    if (path === '/auth/session') {
      return signedIn ? answer({ role: 'reviewer', csrf_token: 'token' })
        : route.fulfill({ status: 401, json: { error: { code: 'unauthenticated', message: '' }, request_id: 'r' } })
    }
    if (path === '/reports') return answer({ items: [report], next_cursor: null })
    if (path === '/media') return answer({ items: sent.length ? [] : [media], next_cursor: null })
    if (path.endsWith('/preview')) return route.fulfill({ contentType: 'image/png', body: picture.buffer })
    sent.push({ headers: route.request().headers(), body: route.request().postDataJSON() })
    return answer({})
  })
  const errors: string[] = []
  page.on('pageerror', (error) => errors.push(error.message))
  page.on('dialog', () => errors.push('dialog'))

  const url = new URL(test.info().project.use.baseURL ?? '')
  url.hostname = `admin.${url.hostname}`
  await page.goto(url.href)
  await expect(page.getByRole('button', { name: '登入' })).toBeVisible()
  signedIn = true
  await page.reload()

  // Text written by strangers stays text, and a reviewer sees no administrator tabs.
  await expect(page.getByText(report.description)).toBeVisible()
  await expect(page.getByRole('button', { name: '法律保全' })).toHaveCount(0)
  await page.getByRole('button', { name: '查看內容' }).click()
  await page.getByRole('button', { name: '檢視縮圖' }).click()
  await expect(page.getByAltText('安全處理後的縮圖')).toBeVisible()
  await expect(page.getByRole('button', { name: '下架' })).toHaveCount(0)
  await page.getByRole('button', { name: '核准', exact: true }).click()
  await expect(page.getByRole('button', { name: '核准公開' })).toBeDisabled()
  await page.getByLabel('理由').fill('checked')
  await page.getByRole('button', { name: '核准公開' }).click()
  await expect(page.getByText('沒有符合的內容。')).toBeVisible()
  expect(sent).toHaveLength(1)
  expect(sent[0]?.body).toEqual({ decision: 'approve', reason: 'checked' })
  expect(sent[0]?.headers).toMatchObject({ 'x-csrf-token': 'token', 'if-match': '"4"' })
  expect(errors).toEqual([])
})
