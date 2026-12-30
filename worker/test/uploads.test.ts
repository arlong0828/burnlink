import { runDurableObjectAlarm, runInDurableObject } from 'cloudflare:test'
import { describe, expect, it } from 'vitest'
import { PNG, PNG_WITH_TEXT } from './fixtures'
import { bindings, Browser, browser, init, key, share, sql, turnstile, upload, vault } from './helpers'

describe('uploads', () => {
  it('publishes a cleaned copy and removes the original', async () => {
    const { owner, started, code, id } = await share({}, PNG_WITH_TEXT)
    expect(await owner.call(200, 'GET', `uploads/${started.upload_id}/status`)).toEqual({ status: 'ready' })
    const [media] = await sql('SELECT upload_key, object_key FROM media WHERE id = ?', id)
    expect(await bindings.MEDIA.head(String(media!.upload_key))).toBe(null)
    const viewer = await browser()
    expect((await viewer.open(code)).status).toBe(201)
    const stream = await viewer.send('GET', `share/${code}/stream`)
    expect(stream.headers.get('Content-Type')).toBe('image/png')
    expect(stream.headers.get('X-Content-Type-Options')).toBe('nosniff')
    expect(new Uint8Array(await stream.arrayBuffer())).toEqual(PNG)
  })

  it('refuses content that is not what it claims to be', async () => {
    const { owner, started, id } = await upload(new TextEncoder().encode('<script>alert(1)</script>'))
    expect(await owner.call(200, 'GET', `uploads/${started.upload_id}/status`)).toEqual({ status: 'rejected' })
    const [media] = await sql('SELECT upload_key, stored FROM media WHERE id = ?', id)
    expect(media!.stored).toBe(0)
    expect(await bindings.MEDIA.head(String(media!.upload_key))).toBe(null)
  })

  it('needs the invite, the challenge, the session and the same origin', async () => {
    const owner = await browser()
    const input = init(PNG, 'a.png', 'image/png')
    expect(await owner.call(403, 'POST', 'uploads/init', { ...input, invite: 'wrong' }, key())).toBe('invalid_invite')
    expect(await owner.call(400, 'POST', 'uploads/init', { ...input, extra: 1 }, key())).toBe('invalid_json')
    expect(await owner.call(422, 'POST', 'uploads/init', input)).toBe('invalid_idempotency_key')
    expect(await owner.call(403, 'POST', 'uploads/init', input, { ...key(), Origin: 'https://evil.test' })).toBe('forbidden_origin')
    expect(await owner.call(403, 'POST', 'uploads/init', input, { ...key(), 'X-CSRF-Token': 'x' })).toBe('invalid_csrf')
    expect(await new Browser().call(401, 'POST', 'uploads/init', input, key())).toBe('unauthenticated')
    turnstile.answer = { success: false }
    expect(await owner.call(403, 'POST', 'uploads/init', input, key())).toBe('challenge_failed')
  })

  it('stores exactly the announced bytes, once, for the same browser only', async () => {
    const owner = await browser()
    const idempotency = key()
    const input = init(PNG, 'a.png', 'image/png')
    const lost = await owner.call(201, 'POST', 'uploads/init', input, idempotency)
    const started = await owner.call(201, 'POST', 'uploads/init', input, idempotency)
    expect(started.media_id).toBe(lost.media_id)
    expect(started.management_credential).not.toBe(lost.management_credential)
    expect(await owner.call(409, 'POST', 'uploads/init', { ...input, bytes: 5 }, idempotency)).toBe('idempotency_mismatch')

    const stranger = await browser()
    const headers = { ...started.put_headers, 'X-CSRF-Token': stranger.csrf }
    expect(await stranger.call(404, 'PUT', started.put_url, PNG, headers)).toBe('not_found')
    expect(await owner.call(422, 'PUT', started.put_url, PNG.slice(1), started.put_headers)).toBe('size_mismatch')
    expect(await owner.call(409, 'POST', 'uploads/complete', { upload_id: started.upload_id })).toBe('upload_incomplete')
    await owner.call(204, 'PUT', started.put_url, PNG, started.put_headers)
    const other = PNG.slice().fill(7)
    expect(await owner.call(412, 'PUT', started.put_url, other, started.put_headers)).toBe('already_uploaded')

    await owner.call(202, 'DELETE', `uploads/${started.upload_id}`)
    expect(await owner.call(409, 'PUT', started.put_url, PNG, started.put_headers)).toBe('upload_cancelled')
    await runDurableObjectAlarm(vault())
    expect((await bindings.MEDIA.list({ prefix: 'uploads/' })).objects).toEqual([])
  })
})

it('forgets deleted media after a day and always plans the next step', async () => {
  const { owner, id, started } = await upload()
  await owner.call(202, 'DELETE', `uploads/${started.upload_id}`)
  await runDurableObjectAlarm(vault())
  await sql('UPDATE media SET deleted_at = deleted_at - 86400000 WHERE id = ?', id)
  await runInDurableObject(vault(), (_, state) => state.storage.setAlarm(Date.now()))
  await runDurableObjectAlarm(vault())
  expect(await sql('SELECT id FROM media WHERE id = ?', id)).toEqual([])
  expect(await runInDurableObject(vault(), (_, state) => state.storage.getAlarm())).toBeGreaterThan(Date.now())
})
