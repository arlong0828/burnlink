import { readFileSync } from 'node:fs'
import { expect, test } from '@playwright/test'
import { compose, owner, visitor } from './helpers.js'

// The bundled Chromium has no H.264 decoder.
test.use({ channel: 'chrome' })
test.describe.configure({ timeout: 120_000 })

test('a video is transcoded, plays, seeks and stops when its link is disabled', async ({ page, browser }) => {
  // The Cloudflare version has no FFmpeg, so its test brings a finished clip.
  const clip = process.env.E2E_VIDEO
  const buffer = clip ? readFileSync(clip) : compose(['exec', '-T', 'worker', 'ffmpeg', '-v', 'error',
    '-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=30', '-f', 'lavfi', '-i', 'sine', '-t', '20',
    '-pix_fmt', 'yuv420p', '-c:v', 'libx264', '-c:a', 'aac', '-movflags', 'frag_keyframe+empty_moov', '-f', 'mp4', 'pipe:1'])
  const path = await owner(page, { name: 'clip.mp4', mimeType: 'video/mp4', buffer }, '不限次數')
  const viewer = await visitor(browser)
  await viewer.goto(path)
  await viewer.getByRole('button', { name: '開始觀看' }).click()
  const video = viewer.locator('video')
  const position = () => video.evaluate((element: HTMLVideoElement) => element.currentTime)
  await video.evaluate((element: HTMLVideoElement) => { element.muted = true; return element.play() })
  await expect.poll(position).toBeGreaterThan(1)
  expect(await video.evaluate((element: HTMLVideoElement) => element.videoWidth)).toBe(640)
  await video.evaluate((element: HTMLVideoElement) => { element.currentTime = 15 })
  await expect.poll(position).toBeGreaterThan(15.5)

  await page.getByRole('button', { name: '停用', exact: true }).click()
  await page.getByRole('button', { name: '停用連結' }).click()
  await expect(page.getByTestId('link')).toContainText('已停用')
  await viewer.reload()
  await expect(viewer.getByRole('heading', { name: '觀看已結束' })).toBeVisible()
})
