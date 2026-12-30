import { env, runDurableObjectAlarm, runInDurableObject, SELF } from 'cloudflare:test'
import { afterEach, beforeEach, expect, vi } from 'vitest'
import type { Env } from '../src/env'
import { PNG } from './fixtures'

const ORIGIN = 'http://localhost'
export const bindings = env as unknown as Env
export const vault = () => bindings.VAULT.get(bindings.VAULT.idFromName('main'))
export const sleep = (milliseconds: number) => new Promise((resolve) => setTimeout(resolve, milliseconds))
export const sql = (query: string, ...values: SqlStorageValue[]) =>
  runInDurableObject(vault(), (_, state) => state.storage.sql.exec(query, ...values).toArray())

export const turnstile: { answer: Record<string, unknown> } = { answer: {} }
beforeEach(() => {
  turnstile.answer = { success: true }
  vi.spyOn(globalThis, 'fetch').mockImplementation(async () => Response.json(turnstile.answer))
})
afterEach(() => { vi.restoreAllMocks() })

/** Behaves like one browser: keeps cookies and sends what the page would send. */
export class Browser {
  private static count = 0
  private readonly cookies = new Map<string, string>()
  private readonly address = `2001:db8:0:${(Browser.count += 1).toString(16)}::1`
  csrf = ''
  /** What Cloudflare reports about the connection. */
  cf: Record<string, string> = {}

  async send(method: string, path: string, body?: unknown, headers: Record<string, string> = {}): Promise<Response> {
    const response = await SELF.fetch(`${ORIGIN}${path.startsWith('/') ? path : `/api/v1/${path}`}`, {
      method, cf: this.cf,
      headers: {
        'CF-Connecting-IP': this.address,
        Cookie: [...this.cookies].map(([name, value]) => `${name}=${value}`).join('; '),
        ...method !== 'GET' && { Origin: ORIGIN, 'X-CSRF-Token': this.csrf },
        ...body !== undefined && !(body instanceof Uint8Array) && { 'Content-Type': 'application/json' },
        ...headers,
      },
      body: body === undefined ? undefined : body instanceof Uint8Array ? body as Uint8Array<ArrayBuffer> : JSON.stringify(body),
    })
    for (const line of response.headers.getSetCookie()) {
      const [, name, value] = /^([^=]+)=([^;]*)/.exec(line)!
      expect(line).toMatch(/; Path=\/; Max-Age=\d+; Secure; HttpOnly; SameSite=Strict$/)
      if (value) this.cookies.set(name!, value)
      else this.cookies.delete(name!)
    }
    return response
  }
  /** Sends and expects the given status; returns the data or the error code. */
  async call(status: number, method: string, path: string, body?: unknown, headers?: Record<string, string>): Promise<any> {
    const response = await this.send(method, path, body, headers)
    const answer = status === 204 ? undefined : await response.json<any>()
    expect(response.status, JSON.stringify(answer)).toBe(status)
    expect(response.headers.get('Cache-Control')).toBe('private, no-store')
    return answer?.data ?? answer?.error.code
  }
  async start(): Promise<this> {
    this.csrf = (await this.call(200, 'POST', 'session')).csrf_token
    return this
  }
  open(path: string, key = crypto.randomUUID()) {
    return this.send('POST', `share/${path}/open`, undefined, { 'Idempotency-Key': key })
  }
}
export const browser = () => new Browser().start()
export const key = () => ({ 'Idempotency-Key': crypto.randomUUID() })

export const init = (content: Uint8Array, name: string, mime: string) => ({
  filename: name, mime, bytes: content.length, expires_in_seconds: 3600, turnstile_token: 'token', invite: 'test-invite',
})
export async function upload(content: Uint8Array<ArrayBuffer> = PNG, name = 'a.png', mime = 'image/png') {
  const owner = await browser()
  const started = await owner.call(201, 'POST', 'uploads/init', init(content, name, mime), key())
  expect((await owner.send('PUT', started.put_url, content, started.put_headers)).status).toBe(204)
  expect(await owner.call(202, 'POST', 'uploads/complete', { upload_id: started.upload_id })).toEqual({ status: 'processing' })
  await runDurableObjectAlarm(vault())
  return { owner, started, id: started.media_id as string }
}
export async function manage(owner: Browser, started: any) {
  return owner.call(200, 'POST', 'management/session', undefined, { Authorization: `Bearer ${started.management_credential}` })
}
export const settings = { password: null, expires_in_seconds: null, max_views: null, burn_after_seconds: null, download_assistance: false }
export async function share(change: object = {}, content?: Uint8Array<ArrayBuffer>, name?: string, mime?: string) {
  const uploaded = await upload(content, name, mime)
  await manage(uploaded.owner, uploaded.started)
  const link = await uploaded.owner.call(201, 'POST', `media/${uploaded.id}/links`, { ...settings, ...change }, key())
  return { ...uploaded, link, code: link.share_url.split('/').pop() as string }
}
