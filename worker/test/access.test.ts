import { runDurableObjectAlarm } from 'cloudflare:test'
import { describe, expect, it } from 'vitest'
import { jpeg, MP4 } from './fixtures'
import { bindings, browser, key, settings, share, sleep, sql, vault } from './helpers'

describe('ending access', () => {
  /** Large enough to stay in transit while nobody reads. */
  async function watching(change: object = {}) {
    const big = new Uint8Array(12_000_000).fill(109)
    big.set(MP4)
    const tail = 12_000_000 - MP4.length
    new DataView(big.buffer).setUint32(MP4.length, tail)
    big.set(new TextEncoder().encode('free'), MP4.length + 4)
    const shared = await share(change, big, 'a.mp4', 'video/mp4')
    const viewer = await browser()
    await viewer.open(shared.code)
    const response = await viewer.send('GET', `share/${shared.code}/stream`)
    const reader = response.body!.getReader()
    await reader.read()
    const drain = async () => {
      for (;;) if ((await reader.read()).done) return 'complete'
    }
    return { ...shared, viewer, drain }
  }

  it('cuts a running transfer when the link is disabled', async () => {
    const { owner, link, code, viewer, drain } = await watching()
    await owner.call(204, 'DELETE', `links/${link.link_id}`)
    await expect(drain()).rejects.toThrow()
    expect(await viewer.call(410, 'GET', `share/${code}/session`)).toBe('session_ended')
    expect(await (await browser()).call(404, 'GET', `share/${code}`)).toBe('not_found')
    await owner.call(204, 'DELETE', `links/${link.link_id}`)
  })

  it('cuts a running transfer at the burn deadline', async () => {
    const { code, viewer, drain } = await watching({ burn_after_seconds: 3 })
    // Starting the countdown also shortens the transfer that is already running.
    await viewer.call(200, 'POST', `share/${code}/start`)
    await sleep(3200)
    await expect(drain()).rejects.toThrow()
  })

  it('deletes media with the credential and ends everything that belongs to it', async () => {
    const { owner, started, id, drain } = await watching()
    expect(await owner.call(428, 'DELETE', `media/${id}`)).toBe('version_required')
    expect(await owner.call(412, 'DELETE', `media/${id}`, undefined, { 'If-Match': '"1"' })).toBe('stale_version')
    const { version } = await owner.call(200, 'GET', `media/${id}`)
    await owner.call(202, 'DELETE', `media/${id}`, undefined, { 'If-Match': `"${version}"` })
    await expect(drain()).rejects.toThrow()
    expect(await owner.call(401, 'GET', `media/${id}`)).toBe('unauthenticated')
    expect(await owner.call(401, 'POST', 'management/session', undefined, { Authorization: `Bearer ${started.management_credential}` })).toBe('unauthenticated')
    await runDurableObjectAlarm(vault())
    const [media] = await sql('SELECT object_key FROM media WHERE id = ?', id)
    expect(await bindings.MEDIA.head(String(media!.object_key))).toBe(null)
  })

  it('withdraws content after an urgent report but not after others', async () => {
    const { code, id } = await share({}, jpeg(1), 'a.jpg', 'image/jpeg')
    const reporter = await browser()
    const report = (category: string, target = code) =>
      reporter.call(202, 'POST', `share/${target}/report`, { category, description: '說明' })
    await report('copyright')
    await reporter.call(200, 'GET', `share/${code}`)
    await report('nonconsensual')
    expect(await reporter.call(404, 'GET', `share/${code}`)).toBe('not_found')
    expect((await report('other', 'A'.repeat(22))).receipt).toMatch(/^[\w-]{36}$/)
    expect(await sql('SELECT category FROM reports WHERE media_id = ? ORDER BY created_at', id)).toHaveLength(2)
  })
})

describe('management', () => {
  it('changes links under a version and never reopens used ones', async () => {
    const { owner, link, code, id } = await share({ max_views: 2 })
    const change = (status: number, body: object, version: number) =>
      owner.call(status, 'PATCH', `links/${link.link_id}`, body, { 'If-Match': `"${version}"` })
    expect(await change(412, { max_views: 5 }, 9)).toBe('stale_version')
    expect(await change(200, { expires_in_seconds: 86_400 }, 1)).toMatchObject({ max_views: 2, version: 2 })
    // A link never outlives its media.
    const media = await owner.call(200, 'GET', `media/${id}`)
    expect(media.links[0].expires_at).toBe(media.expires_at)
    await (await browser()).open(code)
    expect(await change(409, { burn_after_seconds: 5, max_views: null }, 2)).toBe('link_already_viewed')
    expect(await change(422, { max_views: 1 }, 2)).toBe('invalid_max_views')
    await (await browser()).open(code)
    expect(await change(409, { max_views: 9 }, 2)).toBe('link_closed')
  })

  it('creates a link once and hides the media of others', async () => {
    const { owner, id } = await share()
    const idempotency = key()
    const input = { ...settings, password: 'open sesame' }
    const first = await owner.call(201, 'POST', `media/${id}/links`, input, idempotency)
    expect(await owner.call(201, 'POST', `media/${id}/links`, input, idempotency)).toEqual(first)
    expect(await owner.call(409, 'POST', `media/${id}/links`, { ...input, password: 'other words' }, idempotency)).toBe('idempotency_mismatch')
    const other = await share()
    expect(await other.owner.call(404, 'GET', `media/${id}`)).toBe('not_found')
    expect(await other.owner.call(404, 'DELETE', `links/${first.link_id}`)).toBe('not_found')
    await owner.call(204, 'DELETE', 'management/session')
    expect(await owner.call(401, 'GET', `media/${id}`)).toBe('unauthenticated')
  })
})
