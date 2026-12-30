import type { Env } from './env'
import { ApiError, answer } from './http'

export { Vault } from './vault'

/** Everything is decided by one Durable Object. Only the bytes of an upload bypass it. */
export default {
  async fetch(request, env): Promise<Response> {
    const url = new URL(request.url)
    if (!url.pathname.startsWith('/api/v1/')) return answer(async () => { throw new ApiError(404, 'not_found') })
    // The hint only matters when the object is created: close to viewers in Asia.
    const vault = env.VAULT.get(env.VAULT.idFromName('main'), { locationHint: 'apac' })
    const headers = new Headers(request.headers)
    // Set by Cloudflare and overwritten here, so clients cannot choose it.
    headers.set('X-Client-Address', request.headers.get('CF-Connecting-IP') ?? '')
    headers.set('X-Client-Place', encodeURIComponent(JSON.stringify([request.cf?.country ?? '', request.cf?.city ?? ''])))
    if (request.method !== 'PUT') return vault.fetch(new Request(request, { headers }))

    headers.set('X-Content-Length', request.headers.get('Content-Length') ?? '')
    headers.delete('Content-Length')
    const admitted = await vault.fetch(new Request(url, { method: 'PUT', headers }))
    if (!admitted.ok) return admitted
    const { data } = await admitted.json<{ data: { key: string, mime: string } }>()
    return answer(async () => {
      // Never replaces an object, so content cannot change after it was checked.
      const stored = await env.MEDIA.put(data.key, request.body, {
        onlyIf: new Headers({ 'If-None-Match': '*' }), httpMetadata: { contentType: data.mime },
      })
      if (!stored) throw new ApiError(412, 'already_uploaded')
      await vault.contentStored(data.key)
      return { status: 204 }
    })
  },
} satisfies ExportedHandler<Env>
