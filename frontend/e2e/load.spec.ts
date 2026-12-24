import { expect, test } from '@playwright/test'
import { compose, createLink, owner } from './helpers.js'

// Measures one machine, so it runs only on request: LOAD_TEST=1 npx playwright test load --project desktop
test.skip(!process.env.LOAD_TEST, 'set LOAD_TEST=1')
test.describe.configure({ timeout: 300_000 })

const VIEWERS = Number(process.env.LOAD_VIEWERS ?? 50)
const percentile = (values: number[], share: number) =>
  Math.round(values.toSorted((a, b) => a - b)[Math.ceil(values.length * share) - 1] ?? NaN)

test('concurrent viewers stream steadily until the link is disabled', async ({ page, baseURL }) => {
  const buffer = compose(['exec', '-T', 'worker', 'ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=30,noise=alls=40:allf=t',
    '-t', '20', '-pix_fmt', 'yuv420p', '-c:v', 'libx264', '-preset', 'ultrafast', '-b:v', '12M', '-movflags', 'frag_keyframe+empty_moov', '-f', 'mp4', 'pipe:1'])
  await owner(page, { name: 'load.mp4', mimeType: 'video/mp4', buffer })
  const code = (await createLink(page, '不限次數')).split('/').pop()
  const api = `${baseURL}/api/v1`
  const opened: number[] = [], first: number[] = [], ended: number[] = []
  let revoked = 0, early = 0, bytes = 0, stalled = 0, drained = 0

  const prepare = async () => {
    const cookies = new Map<string, string>()
    const call = async (path: string, init: RequestInit = {}) => {
      const response = await fetch(api + path, { ...init, headers: {
        Origin: baseURL ?? '', Cookie: [...cookies].map(([name, value]) => `${name}=${value}`).join('; '), ...init.headers } })
      for (const cookie of response.headers.getSetCookie()) {
        const [pair = ''] = cookie.split(';')
        cookies.set(pair.slice(0, pair.indexOf('=')), pair.slice(pair.indexOf('=') + 1))
      }
      return response
    }
    // The number of new sessions per address and minute is limited on purpose.
    let session = await call('/session', { method: 'POST' })
    while (session.status === 429) {
      await new Promise((done) => setTimeout(done, Number(session.headers.get('retry-after')) * 1000 + Math.random() * 500))
      session = await call('/session', { method: 'POST' })
    }
    return { call, csrf: (await session.json()).data.csrf_token as string }
  }
  const view = async ({ call, csrf }: Awaited<ReturnType<typeof prepare>>) => {
    let start = performance.now()
    const key = crypto.randomUUID()
    const request = () => call(`/share/${code}/open`, { method: 'POST', headers: { 'X-CSRF-Token': csrf, 'Idempotency-Key': key } })
    // The proxy may close a connection that was idle while the sessions were prepared.
    const open = await request().catch(request)
    expect(open.status).toBeLessThan(300)
    opened.push(performance.now() - start)
    start = performance.now()
    let last = start, waiting = true
    // Like a player: requests the file again and again, at about 4 MB/s.
    while (true) {
      const response = await call(`/share/${code}/stream`).catch(() => undefined)
      if (!response?.ok || !response.body) break
      try {
        for await (const chunk of response.body) {
          const now = performance.now()
          if (waiting) { first.push(now - start); waiting = false }
          if (!revoked) { stalled = Math.max(stalled, now - last); bytes += chunk.length; await new Promise((done) => setTimeout(done, chunk.length / 4000)) }
          else drained += chunk.length
          last = performance.now()
        }
      } catch { if (!revoked) early += 1 }
      if (revoked) break
    }
    if (revoked) ended.push(performance.now() - revoked)
    else early += 1
  }
  const prepared = await Promise.all(Array.from({ length: VIEWERS }, prepare))
  const started = performance.now()
  const viewers = Promise.all(prepared.map(view))
  await new Promise((done) => setTimeout(done, 20_000))
  const seconds = (performance.now() - started) / 1000
  await page.getByRole('button', { name: '停用', exact: true }).click()
  const disabled = page.waitForResponse((response) => response.request().method() === 'DELETE')
  await page.getByRole('button', { name: '停用連結' }).click()
  await disabled
  revoked = performance.now()
  await viewers
  console.log(JSON.stringify({ viewers: VIEWERS, fileMB: +(buffer.length / 1e6).toFixed(1), totalMBps: +(bytes / 1e6 / seconds).toFixed(1),
    openMs: { p50: percentile(opened, 0.5), p95: percentile(opened, 0.95) }, firstByteMs: { p50: percentile(first, 0.5), p95: percentile(first, 0.95) },
    longestGapMs: Math.round(stalled), interruptedBeforeDisabling: early, drainedMB: +(drained / 1e6).toFixed(1), endedAfterDisablingMs: { p95: percentile(ended, 0.95), max: percentile(ended, 1) } }))
  expect(early).toBe(0)
  // The end is only reported: clients still drain what the network had buffered. The server side
  // limit is asserted by the integration test fifty_streams_run_undisturbed_until_revoked.
  expect(ended).toHaveLength(VIEWERS)
})
