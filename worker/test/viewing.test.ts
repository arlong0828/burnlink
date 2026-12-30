import { runDurableObjectAlarm } from 'cloudflare:test'
import { describe, expect, it } from 'vitest'
import { MP4 } from './fixtures'
import { bindings, Browser, browser, share, sleep, sql, vault } from './helpers'

describe('viewing', () => {
  it('gives a single view to exactly one of many simultaneous viewers', async () => {
    const { code } = await share({ max_views: 1 })
    expect(code).toMatch(/^[1-9A-HJ-NP-Za-km-z]{6}$/)
    const viewers = await Promise.all(Array.from({ length: 100 }, browser))
    const results = await Promise.all(viewers.map(async (viewer) => (await viewer.open(code)).status))
    expect(results.filter((status) => status === 201)).toHaveLength(1)
    expect(results.filter((status) => status === 404)).toHaveLength(99)
  })

  it('burns on time, keeps the deadline on reload and removes the media', async () => {
    const { code, id } = await share({ burn_after_seconds: 3 })
    const viewer = await browser()
    await viewer.call(200, 'GET', `share/${code}`)
    // Loading takes time that must not be taken from the countdown.
    const opened = (await (await viewer.open(code)).json<any>()).data
    expect(opened.burn_pending_seconds).toBe(3)
    expect(Date.parse(opened.burn_at) - Date.parse(opened.server_now)).toBeLessThanOrEqual(60_000)
    await sleep(1000)
    const view = { data: await viewer.call(200, 'POST', `share/${code}/start`) }
    expect(view.data.burn_pending_seconds).toBe(null)
    expect(Date.parse(view.data.burn_at) - Date.parse(view.data.server_now)).toBeGreaterThan(2900)
    expect(Date.parse(view.data.burn_at) - Date.parse(view.data.server_now)).toBeLessThanOrEqual(3000)
    expect(view.data.expires_at).toBe(view.data.burn_at)
    await sleep(1000)
    expect((await viewer.call(200, 'GET', `share/${code}/session`)).burn_at).toBe(view.data.burn_at)
    expect((await (await viewer.open(code)).json<any>()).data.burn_at).toBe(view.data.burn_at)
    // A second report cannot extend the view.
    expect((await viewer.call(200, 'POST', `share/${code}/start`)).burn_at).toBe(view.data.burn_at)
    expect((await viewer.send('GET', `share/${code}/stream`)).status).toBe(200)
    await sleep(2200)
    expect(await viewer.call(410, 'GET', `share/${code}/stream`)).toBe('session_ended')
    expect(await viewer.call(410, 'GET', `share/${code}/session`)).toBe('session_ended')
    await runDurableObjectAlarm(vault())
    const [media] = await sql('SELECT status, stored, object_key FROM media WHERE id = ?', id)
    expect(media).toMatchObject({ status: 'deleted', stored: 0 })
    expect(await bindings.MEDIA.head(String(media!.object_key))).toBe(null)
    // The viewer still learns that the view has ended.
    expect(await viewer.call(410, 'GET', `share/${code}/session`)).toBe('session_ended')
  })

  it('burns a link whose content never appeared', async () => {
    const { code, id } = await share({ burn_after_seconds: 3 })
    const viewer = await browser()
    await viewer.open(code)
    expect(await (await browser()).call(404, 'POST', `share/${code}/start`)).toBe('not_found')
    await sql('UPDATE links SET burn_at = 1')
    expect(await viewer.call(410, 'POST', `share/${code}/start`)).toBe('session_ended')
    await runDurableObjectAlarm(vault())
    expect((await sql('SELECT status FROM media WHERE id = ?', id))[0]!.status).toBe('deleted')
  })

  it('does not spend a view twice when a response was lost', async () => {
    const { code, owner, id } = await share({ max_views: 3 })
    const viewer = await browser()
    const same = crypto.randomUUID()
    for (let round = 0; round < 3; round += 1) expect((await viewer.open(code, same)).status).toBe(201)
    expect((await owner.call(200, 'GET', `media/${id}`)).links[0].view_count).toBe(1)
  })

  it('asks for the password and limits guessing', async () => {
    const { code, owner, link } = await share({ password: 'open sesame' })
    const viewer = await browser()
    const verify = (status: number, password: string) => viewer.call(status, 'POST', `share/${code}/verify`, { password })
    expect((await viewer.open(code)).status).toBe(403)
    expect(await verify(403, 'wrong password')).toBe('wrong_password')
    await verify(200, 'open sesame')
    // A changed link ends grants that were given before.
    await owner.call(200, 'PATCH', `links/${link.link_id}`, { password: 'another one' }, { 'If-Match': '"1"' })
    expect((await viewer.open(code)).status).toBe(403)
    await verify(200, 'another one')
    expect((await viewer.open(code)).status).toBe(201)
    for (let round = 0; round < 2; round += 1) await verify(403, 'wrong password')
    expect(await verify(429, 'another one')).toBe('rate_limited')
  })

  it('needs the cookie of the viewing browser for the stream', async () => {
    const { code } = await share()
    const viewer = await browser()
    await viewer.open(code)
    expect(await (await browser()).call(401, 'GET', `share/${code}/stream`)).toBe('unauthenticated')
    expect(await new Browser().call(401, 'GET', `share/${code}/stream`)).toBe('unauthenticated')
  })

  it('answers ranges of a cleaned video', async () => {
    const { code } = await share({}, MP4, 'a.mp4', 'video/mp4')
    const viewer = await browser()
    expect((await (await viewer.open(code)).json<any>()).data).toMatchObject({ kind: 'video', mime: 'video/mp4', width: null })
    const whole = new Uint8Array(await (await viewer.send('GET', `share/${code}/stream`)).arrayBuffer())
    expect(whole.length).toBe(MP4.length)
    expect(new TextDecoder('latin1').decode(whole)).not.toContain('SECRET')
    const part = await viewer.send('GET', `share/${code}/stream`, undefined, { Range: 'bytes=10-19' })
    expect(part.status).toBe(206)
    expect(part.headers.get('Content-Range')).toBe(`bytes 10-19/${MP4.length}`)
    expect(new Uint8Array(await part.arrayBuffer())).toEqual(whole.slice(10, 20))
    const beyond = await viewer.send('GET', `share/${code}/stream`, undefined, { Range: `bytes=${MP4.length}-` })
    expect(beyond.status).toBe(416)
    expect(beyond.headers.get('Content-Range')).toBe(`bytes */${MP4.length}`)
  })

  it('still opens links with a long code', async () => {
    const { link } = await share()
    const old = 'UyiOQP_QKPlxtJjvmUmMmA'
    await sql('UPDATE links SET code = ? WHERE id = ?', old, link.link_id)
    expect((await (await browser()).open(old)).status).toBe(201)
  })

  it('offers the file for saving only when the owner allows it', async () => {
    for (const [allowed, expected] of [[true, 'attachment; filename="securelink.png"'], [false, 'inline']] as const) {
      const { code } = await share({ download_assistance: allowed })
      const viewer = await browser()
      await viewer.open(code)
      const saved = await viewer.send('GET', `share/${code}/stream?download=1`)
      expect(saved.headers.get('Content-Disposition')).toBe(expected)
      await saved.arrayBuffer()
      const shown = await viewer.send('GET', `share/${code}/stream`)
      expect(shown.headers.get('Content-Disposition')).toBe('inline')
      await shown.arrayBuffer()
    }
  })

  it('tells the uploader roughly where a link was opened, also after it burned', async () => {
    const { code, owner, id, started, link } = await share({ burn_after_seconds: 3 })
    const viewer = await browser()
    viewer.cf = { country: 'TW', city: '台中' }
    const headers = {
      'Idempotency-Key': crypto.randomUUID(), 'User-Agent': 'Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X)',
      'X-Client-Place': encodeURIComponent('["US","Forged"]'),
    }
    for (let round = 0; round < 2; round += 1) expect((await viewer.send('POST', `share/${code}/open`, undefined, headers)).status).toBe(201)
    const expected = [{ country: 'TW', city: '台中', device: 'iPhone', opened_at: expect.any(String) }]
    expect((await owner.call(200, 'GET', `media/${id}`)).links[0].visits).toEqual(expected)

    const [view] = await sql('SELECT id FROM views WHERE link_id = ?', link.link_id)
    await sql('UPDATE links SET burn_at = 1 WHERE id = ?', link.link_id)
    await runDurableObjectAlarm(vault())
    const authorization = { Authorization: `Bearer ${started.management_credential}` }
    expect(await owner.call(401, 'POST', 'management/session', undefined, authorization)).toBe('unauthenticated')
    expect(await owner.call(200, 'POST', 'management/history', undefined, authorization)).toEqual({ visits: expected })
    expect(await viewer.call(401, 'POST', 'management/history', undefined, { Authorization: `Bearer ${'A'.repeat(43)}` })).toBe('unauthenticated')
    // Removed for good together with the content.
    await sql('UPDATE media SET deleted_at = 1 WHERE id = ?', id)
    await runDurableObjectAlarm(vault())
    expect(await sql('SELECT * FROM visits WHERE view_id = ?', view!.id!)).toEqual([])
  })

  it('deletes the list of views when the uploader deletes the content', async () => {
    const { code, owner, id, link } = await share()
    await (await browser()).open(code)
    const [view] = await sql('SELECT id FROM views WHERE link_id = ?', link.link_id)
    const { version, links } = await owner.call(200, 'GET', `media/${id}`)
    expect(links[0].visits).toMatchObject([{ country: '', city: '', device: '其他裝置' }])
    await owner.call(202, 'DELETE', `media/${id}`, undefined, { 'If-Match': `"${version}"` })
    expect(await sql('SELECT * FROM visits WHERE view_id = ?', view!.id!)).toEqual([])
  })
})
