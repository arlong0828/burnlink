/** Codes are part of the public API; the frontend translates them. */
export class ApiError extends Error {
  constructor(readonly status: number, readonly code: string, readonly retryAfter?: number) {
    super(code)
  }
}

export const invalid = (code: string) => new ApiError(422, code)
export const notFound = () => new ApiError(404, 'not_found')
export const conflict = (code: string) => new ApiError(409, code)
export const forbidden = (code: string) => new ApiError(403, code)
export const unauthenticated = () => new ApiError(401, 'unauthenticated')
export const ended = () => new ApiError(410, 'session_ended')

export function protect(response: Response, requestId: string): Response {
  const headers = response.headers
  headers.set('X-Request-ID', requestId)
  headers.set('Cache-Control', 'private, no-store')
  headers.set('Referrer-Policy', 'no-referrer')
  headers.set('X-Content-Type-Options', 'nosniff')
  headers.set('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'; base-uri 'none'")
  headers.set('Permissions-Policy', 'camera=(), microphone=(), geolocation=()')
  return response
}

/** Runs a handler and gives every answer the same envelope and headers. */
export async function answer(run: (requestId: string) => Promise<Response | Reply>): Promise<Response> {
  const requestId = crypto.randomUUID()
  try {
    const result = await run(requestId)
    if (result instanceof Response) return protect(result, requestId)
    const response = result.status === 204
      ? new Response(null, { status: 204 })
      : Response.json({ data: result.data, request_id: requestId }, { status: result.status })
    for (const cookie of result.cookies ?? []) response.headers.append('Set-Cookie', cookie)
    return protect(response, requestId)
  } catch (error) {
    // Messages of unexpected errors can quote data, so only their type is logged.
    if (!(error instanceof ApiError)) {
      console.error({ event: 'request_failed', request_id: requestId, type: error instanceof Error ? error.name : 'unknown' })
    }
    const known = error instanceof ApiError ? error : new ApiError(500, 'internal')
    const response = Response.json(
      { error: { code: known.code, message: known.code.replaceAll('_', ' ') }, request_id: requestId },
      { status: known.status })
    if (known.retryAfter) response.headers.set('Retry-After', String(known.retryAfter))
    return protect(response, requestId)
  }
}

export interface Reply { status: number, data?: unknown, cookies?: string[] }

export function cookie(request: Request, name: string): string {
  for (const pair of (request.headers.get('Cookie') ?? '').split(';')) {
    const split = pair.indexOf('=')
    if (split > 0 && pair.slice(0, split).trim() === name) return pair.slice(split + 1).trim()
  }
  return ''
}

// __Host- forbids a Domain attribute and requires Secure and Path=/.
export function setCookie(name: string, value: string, seconds: number): string {
  return `${name}=${value}; Path=/; Max-Age=${seconds}; Secure; HttpOnly; SameSite=Strict`
}

type Kind = 'string' | 'number' | 'boolean'
/** `?` marks a field that may be absent or null. */
type Shape = Record<string, Kind | `${Kind}?`>

const MAX_JSON_BYTES = 16 * 1024

/** Reads a JSON object. Unknown fields and wrong types are refused. */
export async function readJson(request: Request, shape: Shape): Promise<Record<string, unknown>> {
  if (!request.headers.get('Content-Type')?.toLowerCase().startsWith('application/json')) {
    throw new ApiError(415, 'invalid_json')
  }
  const tooLarge = new ApiError(413, 'too_large')
  if (Number(request.headers.get('Content-Length') ?? 0) > MAX_JSON_BYTES) throw tooLarge
  const text = await request.text()
  if (new TextEncoder().encode(text).length > MAX_JSON_BYTES) throw tooLarge
  const malformed = new ApiError(400, 'invalid_json')
  let value: unknown
  try { value = JSON.parse(text) } catch { throw malformed }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw malformed
  const object = value as Record<string, unknown>
  if (Object.keys(object).some((key) => !Object.hasOwn(shape, key))) throw malformed
  for (const [key, type] of Object.entries(shape)) {
    const field = object[key]
    if (type.endsWith('?') && (field === undefined || field === null)) continue
    if (typeof field !== type.replace('?', '')) throw malformed
    if (typeof field === 'number' && !(Number.isSafeInteger(field) && field >= 0)) throw malformed
  }
  return object
}
