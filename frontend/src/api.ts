import axios, { AxiosError } from 'axios'

export interface Session {
  csrf_token: string
  upload_enabled: boolean
  turnstile_site_key: string
  image_max_bytes: number
  video_max_bytes: number
  max_retention_seconds: number
}
export interface StartedUpload {
  upload_id: string
  media_id: string
  put_url: string
  put_headers: Record<string, string>
  media_expires_at: string
  management_credential: string
}
export interface Media {
  media_id: string
  kind: 'image' | 'video'
  status: string
  bytes: number
  created_at: string
  expires_at: string
  version: number
  links: ShareLink[]
}
export type UploadState =
  | 'awaiting_upload' | 'processing' | 'in_review' | 'ready' | 'rejected' | 'cancelled'

export class ApiError extends Error {
  readonly code: string
  constructor(code: string) {
    super(code)
    this.code = code
  }
}

const client = axios.create({ baseURL: '/api/v1', timeout: 20_000 })
let session: Promise<Session> | undefined

async function unwrap<T>(request: Promise<{ data: { data: T } }>): Promise<T> {
  try {
    return (await request).data.data
  } catch (error) {
    if (error instanceof AxiosError) {
      throw new ApiError(error.response?.data?.error?.code ?? 'network')
    }
    throw error
  }
}

/** The CSRF token lives in memory only; a reload asks for it again. */
export function startSession(): Promise<Session> {
  session ??= unwrap<Session>(client.post('/session')).catch((error) => {
    session = undefined
    throw error
  })
  return session
}

async function headers(extra: Record<string, string> = {}) {
  return { 'X-CSRF-Token': (await startSession()).csrf_token, ...extra }
}

/** The session cookie can expire while the page stays open, so refresh it once. */
async function withSession<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run()
  } catch (error) {
    if (!(error instanceof ApiError) || error.code !== 'invalid_csrf') throw error
    session = undefined
    return run()
  }
}

export interface InitInput {
  filename: string
  mime: string
  bytes: number
  expires_in_seconds: number
  turnstile_token: string
  invite: string
}

export function initUpload(input: InitInput, idempotencyKey: string): Promise<StartedUpload> {
  return withSession(async () =>
    unwrap(client.post('/uploads/init', input, { headers: await headers({ 'Idempotency-Key': idempotencyKey }) })))
}

export async function putFile(
  upload: StartedUpload, file: File, signal: AbortSignal, onProgress: (ratio: number) => void,
): Promise<void> {
  try {
    // A plain axios call: the API client's settings and headers must not reach storage.
    await axios.put(upload.put_url, file, {
      headers: upload.put_headers,
      signal,
      onUploadProgress: (event) => onProgress(event.total ? event.loaded / event.total : 0),
    })
  } catch (error) {
    // 412: an earlier attempt already stored the file; completion verifies its size.
    if (error instanceof AxiosError && error.response?.status === 412) return
    throw new ApiError(axios.isCancel(error) ? 'aborted' : 'upload_failed')
  }
}

export function completeUpload(uploadId: string): Promise<{ status: UploadState }> {
  return withSession(async () =>
    unwrap(client.post('/uploads/complete', { upload_id: uploadId }, { headers: await headers() })))
}
export function uploadStatus(uploadId: string): Promise<{ status: UploadState }> {
  return unwrap(client.get(`/uploads/${uploadId}/status`))
}
export function cancelUpload(uploadId: string): Promise<unknown> {
  return withSession(async () =>
    unwrap(client.delete(`/uploads/${uploadId}`, { headers: await headers() })))
}

export function openManagement(credential: string): Promise<Media> {
  return withSession(async () =>
    unwrap(client.post('/management/session', undefined, {
      headers: await headers({ Authorization: `Bearer ${credential}` }),
    })))
}
/** Who opened content that has already ended. */
export function viewHistory(credential: string): Promise<{ visits: Visit[] }> {
  return withSession(async () =>
    unwrap(client.post('/management/history', undefined, { headers: await headers({ Authorization: `Bearer ${credential}` }) })))
}
export function closeManagement(): Promise<unknown> {
  return withSession(async () => client.delete('/management/session', { headers: await headers() }))
}
export function getMedia(id: string): Promise<Media> {
  return unwrap(client.get(`/media/${id}`))
}
export function deleteMedia(media: Media): Promise<unknown> {
  return withSession(async () =>
    unwrap(client.delete(`/media/${media.media_id}`, {
      headers: await headers({ 'If-Match': `"${media.version}"` }),
    })))
}

export interface ShareLink {
  link_id: string
  share_url: string
  status: 'ready' | 'viewing' | 'burned' | 'expired' | 'revoked'
  has_password: boolean
  expires_at: string
  max_views: number | null
  view_count: number
  burn_after_seconds: number | null
  download_assistance: boolean
  version: number
  /** Newest first. Only the Cloudflare version records them. */
  visits?: Visit[]
}
export interface Visit {
  opened_at: string
  country: string
  city: string
  device: string
}
export interface NewLink {
  password: string | null
  expires_in_seconds: number | null
  max_views: number | null
  burn_after_seconds: number | null
  download_assistance: boolean
}
/** Absent fields stay as they are; null removes a value. */
export type LinkChange = Partial<NewLink>

export interface View {
  viewer_alias: string
  server_now: string
  expires_at: string
  burn_at: string | null
  /** Set while a burning link waits for its content to appear. The Rust version never sends it. */
  burn_pending_seconds?: number | null
  kind: 'image' | 'video'
  mime: string
  /** The Cloudflare version does not know the size of videos. */
  width: number | null
  height: number | null
  download_assistance: boolean
}

export function createLink(mediaId: string, link: NewLink, idempotencyKey: string): Promise<ShareLink> {
  return withSession(async () =>
    unwrap(client.post(`/media/${mediaId}/links`, link, { headers: await headers({ 'Idempotency-Key': idempotencyKey }) })))
}
export function changeLink(link: ShareLink, change: LinkChange): Promise<ShareLink> {
  return withSession(async () =>
    unwrap(client.patch(`/links/${link.link_id}`, change, { headers: await headers({ 'If-Match': `"${link.version}"` }) })))
}
export function revokeLink(link: ShareLink): Promise<unknown> {
  return withSession(async () => unwrap(client.delete(`/links/${link.link_id}`, { headers: await headers() })))
}

const share = (code: string) => `/share/${encodeURIComponent(code)}`
export function checkShare(code: string): Promise<{ available: boolean }> {
  return unwrap(client.get(share(code)))
}
export function verifyShare(code: string, password: string): Promise<unknown> {
  return withSession(async () =>
    unwrap(client.post(`${share(code)}/verify`, { password }, { headers: await headers() })))
}
export function openShare(code: string, idempotencyKey: string): Promise<View> {
  return withSession(async () =>
    unwrap(client.post(`${share(code)}/open`, undefined, { headers: await headers({ 'Idempotency-Key': idempotencyKey }) })))
}
/** Tells the server that the content is visible, which starts the countdown of a burning link. */
export function startCountdown(code: string): Promise<View> {
  return withSession(async () => unwrap(client.post(`${share(code)}/start`, undefined, { headers: await headers() })))
}
export async function viewSession(code: string): Promise<View> {
  await startSession()
  return unwrap(client.get(`${share(code)}/session`))
}
/** `attempt` only makes the URL differ, so that an element loads again. */
export function streamUrl(code: string, attempt: number): string {
  return `/api/v1${share(code)}/stream?attempt=${attempt}`
}

export function reportShare(code: string, category: string, description: string): Promise<{ receipt: string }> {
  return withSession(async () =>
    unwrap(client.post(`/share/${encodeURIComponent(code)}/report`, { category, description }, { headers: await headers() })))
}
