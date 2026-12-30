import { DurableObject } from 'cloudflare:workers'
import { createHmac, randomBytes, randomInt, scryptSync, timingSafeEqual } from 'node:crypto'
import type { Env } from './env'
import {
  ApiError, answer, conflict, cookie, ended, forbidden, invalid, notFound, readJson, setCookie, unauthenticated,
  type Reply,
} from './http'
import { cleanImage, cleanVideo, InvalidMedia, isWebm } from './media'
import { checkPassword, checkUpload, device, network, selectRange, shareOrigin, validKey, viewLimit } from './rules'
import { SCHEMA } from './schema'

const SECOND = 1000
const MINUTE = 60 * SECOND
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR
const SESSION_SECONDS = 86_400
const MANAGEMENT_SECONDS = 1800
const GRANT_SECONDS = 120
const VIEW_SECONDS = 300
/** How long a burning link may take to load before its countdown has to start. */
const LOAD_SECONDS = 60
const UPLOAD_SECONDS = 900
const MAX_LINKS = 50
const MAX_VISITS = 50
const MAX_STREAMS = 100
const MAX_STREAMS_PER_VIEW = 2
const RANGE_BYTES = 1024 * 1024
const PASSWORD_ATTEMPTS = 5
const PASSWORD_ATTEMPTS_PER_LINK = 100
const PROCESS_ATTEMPTS = 5
const REPORT_RETENTION = 90 * DAY
const SESSION_COOKIE = '__Host-sl_session'
const MANAGEMENT_COOKIE = '__Host-sl_manage'
const CATEGORIES = ['illegal', 'nonconsensual', 'child_safety', 'malware', 'copyright', 'other']
/** Severe harm: access is withdrawn first and checked afterwards. */
const URGENT = ['nonconsensual', 'child_safety']

type Row = Record<string, SqlStorageValue>
interface Actor { id: string, client: string }
interface Stream { view: number, stop: () => void, endAt: (time: number) => void }

// Conditions shared by all queries on `links l JOIN media m`. Each takes the time three times.
const LINK_IS_LIVE = `l.status IN ('ready', 'viewing') AND l.expires_at > ? AND (l.burn_at IS NULL OR l.burn_at > ?)
  AND m.status = 'ready' AND m.expires_at > ?`
const HAS_VIEWS_LEFT = '(l.max_views IS NULL OR l.view_count < l.max_views)'
const JOINED = 'views v JOIN links l ON l.id = v.link_id JOIN media m ON m.id = l.media_id'

const iso = (time: SqlStorageValue | undefined) => new Date(time as number).toISOString()
const token = () => randomBytes(32).toString('base64url')
const isToken = (value: string) => /^[\w-]{43}$/.test(value)
// Links made before codes became short have 22 or 8 characters and stay valid.
const isCode = (value: string) => /^([\w-]{22}|[\w-]{8}|[\w-]{6})$/.test(value)
// No characters that look alike. Against guessing, 58^6 (38 billion) codes rely on the request limit
// and on the few links that exist at a time; a password protects what is more sensitive.
const CODE_ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz'
// Codes share the address space with these pages.
const PAGES = ['manage', 'report']
function shareCode(): string {
  const code = Array.from({ length: 6 }, () => CODE_ALPHABET[randomInt(CODE_ALPHABET.length)]).join('')
  return PAGES.includes(code) ? shareCode() : code
}
const isTestingSecret = (secret: string) => /^\dx0{15}/.test(secret)

/**
 * Holds all state of the service. There is one instance, and code between two `await`s runs
 * without interruption, so a check and the change that depends on it cannot be separated by
 * another request. Changes are therefore written in one go, after every check.
 */
export class Vault extends DurableObject<Env> {
  private readonly sql: SqlStorage
  private readonly streams = new Set<Stream>()

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env)
    this.sql = ctx.storage.sql
    this.sql.exec(SCHEMA)
  }

  override async fetch(request: Request): Promise<Response> {
    return answer(async (requestId) => {
      if ((this.env.TOKEN_KEY ?? '').length < 32) {
        console.error({ event: 'missing_secret', name: 'TOKEN_KEY' })
        throw new ApiError(503, 'unavailable')
      }
      try {
        return await this.route(request, requestId)
      } finally {
        if (request.method !== 'GET') await this.arrange()
      }
    })
  }

  private route(request: Request, requestId: string): Promise<Reply | Response> | Reply {
    const [area = '', id = '', action = '', ...rest] = new URL(request.url).pathname.split('/').slice(3)
    if (rest.length) throw notFound()
    switch (`${request.method} ${area}/${['share', 'media', 'links', 'uploads'].includes(area)
      && !['init', 'complete'].includes(id) ? '*' : id}${action && `/${action}`}`) {
      case 'POST session/': return this.startSession(request)
      case 'POST uploads/init': return this.initUpload(request)
      case 'POST uploads/complete': return this.completeUpload(request)
      case 'PUT uploads/*/content': return this.admitContent(request, id)
      case 'GET uploads/*/status': return this.uploadStatus(request, id)
      case 'DELETE uploads/*': return this.cancelUpload(request, id)
      case 'POST management/session': return this.startManagement(request)
      case 'POST management/history': return this.history(request)
      case 'DELETE management/session': return this.endManagement(request)
      case 'GET media/*': return { status: 200, data: this.mediaView(request, this.managed(request, id)) }
      case 'DELETE media/*': return this.deleteMedia(request, id)
      case 'POST media/*/links': return this.createLink(request, id)
      case 'PATCH links/*': return this.changeLink(request, id)
      case 'DELETE links/*': return this.revokeLink(request, id)
      case 'GET share/*': return this.prompt(request, id)
      case 'POST share/*/verify': return this.verify(request, id)
      case 'POST share/*/open': return this.open(request, id)
      case 'POST share/*/start': return this.startCountdown(request, id)
      case 'GET share/*/session': return this.viewSession(request, id)
      case 'GET share/*/stream': return this.stream(request, id)
      case 'POST share/*/report': return this.report(request, id, requestId)
      default: throw notFound()
    }
  }

  // ---- Shared helpers

  private one(query: string, ...values: SqlStorageValue[]): Row | undefined {
    return this.sql.exec(query, ...values).toArray()[0]
  }
  private count(query: string, ...values: SqlStorageValue[]): number {
    return Number(Object.values(this.one(query, ...values) ?? {})[0] ?? 0)
  }

  /** The purpose keeps hashes of different uses apart. */
  private hash(purpose: string, ...parts: string[]): string {
    return createHmac('sha256', this.env.TOKEN_KEY!).update(JSON.stringify([purpose, ...parts])).digest('base64url')
  }
  private equal(left: string, right: string): boolean {
    return timingSafeEqual(Buffer.from(this.hash('compare', left)), Buffer.from(this.hash('compare', right)))
  }

  /** Fixed window counter. */
  private limit(scope: string, subject: string, limit: number, window = MINUTE): void {
    const now = Date.now()
    const row = this.one(
      `INSERT INTO limits (id, hits, resets_at) VALUES (?, 1, ?) ON CONFLICT (id) DO UPDATE SET
       hits = IIF(resets_at <= ?, 1, hits + 1), resets_at = IIF(resets_at <= ?, excluded.resets_at, resets_at)
       RETURNING hits, resets_at`, `${scope}:${subject}`, now + window, now, now)!
    if (Number(row.hits) > limit) {
      throw new ApiError(429, 'rate_limited', Math.max(1, Math.ceil((Number(row.resets_at) - now) / SECOND)))
    }
  }

  /** Pseudonym of the caller's address that changes daily. */
  private client(request: Request): string {
    return this.hash('client', new Date().toISOString().slice(0, 10), network(request.headers.get('X-Client-Address') ?? ''))
  }

  private sameOrigin(request: Request): void {
    const site = request.headers.get('Sec-Fetch-Site')
    if (request.headers.get('Origin') !== new URL(request.url).origin || (site && site !== 'same-origin')) {
      throw forbidden('forbidden_origin')
    }
  }
  private visitor(request: Request): Actor {
    const value = cookie(request, SESSION_COOKIE)
    const id = isToken(value) ? this.hash('session', value) : ''
    if (!id || !this.one('SELECT 1 FROM sessions WHERE id = ? AND expires_at > ?', id, Date.now())) throw unauthenticated()
    return { id, client: this.client(request) }
  }
  /** State changes need the same origin and the CSRF token of the session as well. */
  private actor(request: Request): Actor {
    this.sameOrigin(request)
    const actor = this.visitor(request)
    const expected = this.hash('csrf', cookie(request, SESSION_COOKIE))
    if (!this.equal(expected, request.headers.get('X-CSRF-Token') ?? '')) throw forbidden('invalid_csrf')
    return actor
  }

  private idempotencyHash(request: Request): string {
    const key = request.headers.get('Idempotency-Key') ?? ''
    if (!validKey(key)) throw invalid('invalid_idempotency_key')
    return this.hash('idempotency', key)
  }
  private expectedVersion(request: Request): number {
    const match = /^"?(\d+)"?$/.exec(request.headers.get('If-Match') ?? '')
    if (!match) throw new ApiError(428, 'version_required')
    return Number(match[1])
  }

  // ---- Browser session

  private startSession(request: Request): Reply {
    this.sameOrigin(request)
    let value = cookie(request, SESSION_COOKIE)
    let cookies: string[] = []
    try {
      this.visitor(request)
    } catch {
      this.limit('session', this.client(request), 30)
      value = token()
      this.sql.exec('INSERT INTO sessions VALUES (?, ?)', this.hash('session', value), Date.now() + SESSION_SECONDS * SECOND)
      cookies = [setCookie(SESSION_COOKIE, value, SESSION_SECONDS)]
    }
    return {
      status: 200, cookies, data: {
        csrf_token: this.hash('csrf', value),
        upload_enabled: Boolean(this.env.UPLOAD_INVITE && this.env.TURNSTILE_SECRET),
        turnstile_site_key: this.env.TURNSTILE_SITE_KEY,
        image_max_bytes: Number(this.env.IMAGE_MAX_BYTES),
        video_max_bytes: Number(this.env.VIDEO_MAX_BYTES),
        max_retention_seconds: Number(this.env.MAX_RETENTION_SECONDS),
      },
    }
  }

  // ---- Uploads

  private async initUpload(request: Request): Promise<Reply> {
    const actor = this.actor(request)
    const input = await readJson(request, {
      filename: 'string', mime: 'string', bytes: 'number', expires_in_seconds: 'number', turnstile_token: 'string', invite: 'string',
    }) as { filename: string, mime: string, bytes: number, expires_in_seconds: number, turnstile_token: string, invite: string }
    if (!this.env.UPLOAD_INVITE || !this.env.TURNSTILE_SECRET) throw new ApiError(503, 'uploads_disabled')
    this.limit('upload', actor.client, Number(this.env.UPLOADS_PER_MINUTE))
    if (!this.equal(this.env.UPLOAD_INVITE, input.invite)) throw forbidden('invalid_invite')
    const idempotency = this.idempotencyHash(request)
    const kind = checkUpload({ filename: input.filename, mime: input.mime, bytes: input.bytes, seconds: input.expires_in_seconds }, {
      image: Number(this.env.IMAGE_MAX_BYTES), video: Number(this.env.VIDEO_MAX_BYTES), retention: Number(this.env.MAX_RETENTION_SECONDS),
    })
    // The challenge differs between retries and is therefore not part of the request.
    const content = JSON.stringify([input.mime, input.bytes, input.expires_in_seconds])
    const find = 'SELECT * FROM media WHERE session = ? AND idempotency_hash = ?'
    const credential = token()
    const credentialHash = this.hash('credential', credential)

    const earlier = this.one(find, actor.id, idempotency)
    if (earlier) {
      if (earlier.request !== content) throw conflict('idempotency_mismatch')
      if (earlier.status !== 'pending' || Number(earlier.upload_expires_at) <= Date.now()) throw conflict('upload_already_used')
      // The first response was lost. Its credential cannot be shown again, so it is replaced.
      this.sql.exec('UPDATE media SET credential_hash = ? WHERE id = ?', credentialHash, earlier.id!)
      return this.startedUpload(request, earlier, credential)
    }

    await this.passChallenge(input.turnstile_token, new URL(request.url).hostname)

    // Other requests may have run during the challenge.
    if (this.one(find, actor.id, idempotency)) throw conflict('request_in_progress')
    const stored = this.count('SELECT COALESCE(SUM(size), 0) FROM media WHERE stored = 1')
    if (stored + input.bytes > Number(this.env.STORAGE_LIMIT_BYTES)) {
      console.warn({ event: 'storage_limit_reached' })
      throw new ApiError(503, 'uploads_disabled')
    }
    const daily = Number(this.env.DAILY_UPLOAD_LIMIT)
    this.limit('upload-day', actor.client, daily, DAY)
    this.limit('upload-day', actor.id, daily, DAY)
    const now = Date.now()
    const row = this.one(
      `INSERT INTO media (id, upload_id, session, kind, mime, size, created_at, expires_at, upload_expires_at,
       idempotency_hash, request, credential_hash, upload_key) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *`,
      crypto.randomUUID(), crypto.randomUUID(), actor.id, kind, input.mime, input.bytes, now,
      now + input.expires_in_seconds * SECOND, now + UPLOAD_SECONDS * SECOND, idempotency, content, credentialHash,
      `uploads/${crypto.randomUUID()}`)!
    return this.startedUpload(request, row, credential)
  }

  private startedUpload(request: Request, media: Row, credential: string): Reply {
    return {
      status: 201, data: {
        upload_id: media.upload_id,
        media_id: media.id,
        put_url: `/api/v1/uploads/${media.upload_id}/content`,
        put_headers: {
          'Content-Type': media.mime, 'If-None-Match': '*', 'X-CSRF-Token': this.hash('csrf', cookie(request, SESSION_COOKIE)),
        },
        media_expires_at: iso(media.expires_at),
        management_credential: credential,
      },
    }
  }

  private async passChallenge(response: string, hostname: string): Promise<void> {
    const secret = this.env.TURNSTILE_SECRET!
    const testing = isTestingSecret(secret)
    if (testing && hostname !== 'localhost') {
      console.error({ event: 'testing_secret_refused' })
      throw new ApiError(503, 'unavailable')
    }
    if (!response || response.length > 2048) throw forbidden('challenge_failed')
    let result: { success?: boolean, hostname?: string, action?: string }
    try {
      const answered = await fetch('https://challenges.cloudflare.com/turnstile/v0/siteverify', {
        method: 'POST', body: new URLSearchParams({ secret, response }), signal: AbortSignal.timeout(5000),
      })
      result = await answered.json()
    } catch {
      console.error({ event: 'challenge_service_unavailable' })
      throw new ApiError(503, 'unavailable')
    }
    // Testing keys report a fixed hostname and no action.
    if (!result.success || (!testing && (result.hostname !== hostname || result.action !== 'upload'))) {
      throw forbidden('challenge_failed')
    }
  }

  private ownUpload(actor: Actor, id: string): Row {
    const media = this.one('SELECT * FROM media WHERE upload_id = ? AND session = ?', id, actor.id)
    if (!media) throw notFound()
    return media
  }

  /** Called by the Worker before it stores the body, which never passes through this object. */
  private admitContent(request: Request, id: string): Reply {
    const media = this.ownUpload(this.actor(request), id)
    if (media.status === 'deleted') throw conflict('upload_cancelled')
    if (media.status !== 'pending' || Number(media.upload_expires_at) <= Date.now()) throw conflict('upload_expired')
    if (request.headers.get('X-Content-Length') !== String(media.size)) throw invalid('size_mismatch')
    return { status: 200, data: { key: media.upload_key, mime: media.mime } }
  }

  /** The upload may have been cancelled while its body was still arriving. */
  async contentStored(key: string): Promise<void> {
    if (!this.one("SELECT 1 FROM media WHERE upload_key = ? AND status <> 'deleted'", key)) await this.env.MEDIA.delete(key)
  }

  private async completeUpload(request: Request): Promise<Reply> {
    const actor = this.actor(request)
    const { upload_id: id } = await readJson(request, { upload_id: 'string' }) as { upload_id: string }
    const media = this.ownUpload(actor, id)
    if (media.status === 'pending') {
      if (Number(media.upload_expires_at) <= Date.now()) throw conflict('upload_expired')
      const object = await this.env.MEDIA.head(String(media.upload_key))
      if (object?.size !== media.size) throw conflict('upload_incomplete')
      this.sql.exec("UPDATE media SET status = 'processing', version = version + 1 WHERE id = ? AND status = 'pending'", media.id!)
    }
    const status = this.stage(this.ownUpload(actor, id))
    if (status === 'cancelled') throw conflict('upload_cancelled')
    return { status: 202, data: { status } }
  }

  private stage(media: Row): string {
    if (media.status === 'deleted' || Number(media.expires_at) <= Date.now()) return 'cancelled'
    if (media.status === 'pending') return 'awaiting_upload'
    return media.status === 'review' ? 'in_review' : String(media.status)
  }
  private uploadStatus(request: Request, id: string): Reply {
    return { status: 200, data: { status: this.stage(this.ownUpload(this.visitor(request), id)) } }
  }
  private cancelUpload(request: Request, id: string): Reply {
    this.remove(this.ownUpload(this.actor(request), id).id as string)
    return { status: 202, data: { status: 'cancelled' } }
  }

  // ---- Management

  /** The media that the management cookie belongs to. Other media look nonexistent. */
  private managed(request: Request, id?: string): Row {
    const value = cookie(request, MANAGEMENT_COOKIE)
    const now = Date.now()
    const media = isToken(value) && this.one(
      `SELECT m.* FROM grants g JOIN media m ON m.id = g.media_id WHERE g.id = ? AND g.link_id IS NULL
       AND g.expires_at > ? AND m.status <> 'deleted' AND m.expires_at > ?`, this.hash('management', value), now, now)
    if (!media) throw unauthenticated()
    if (id !== undefined && media.id !== id) throw notFound()
    return media
  }

  private credential(request: Request, actor: Actor): string {
    this.limit('credential', actor.client, Number(this.env.CREDENTIAL_ATTEMPTS_PER_MINUTE))
    return /^Bearer (.*)$/.exec(request.headers.get('Authorization') ?? '')?.[1] ?? ''
  }
  /** Who opened content that has already ended. Everything else about it is gone. */
  private history(request: Request): Reply {
    const credential = this.credential(request, this.actor(request))
    const media = isToken(credential) && this.one('SELECT id FROM media WHERE credential_hash = ?', this.hash('credential', credential))
    if (!media) throw unauthenticated()
    return { status: 200, data: { visits: this.visits('l.media_id', media.id!) } }
  }
  private visits(column: 'l.id' | 'l.media_id', id: SqlStorageValue) {
    return this.sql.exec(`SELECT i.* FROM visits i JOIN views v ON v.id = i.view_id JOIN links l ON l.id = v.link_id
      WHERE ${column} = ? ORDER BY i.view_id DESC LIMIT ${MAX_VISITS}`, id).toArray()
      .map((visit) => ({ opened_at: iso(visit.opened_at), country: visit.country, city: visit.city, device: visit.device }))
  }
  private recordVisit(request: Request, view: SqlStorageValue): void {
    let place: unknown[] = []
    try {
      place = JSON.parse(decodeURIComponent(request.headers.get('X-Client-Place') ?? '')) as unknown[]
    } catch { /* Unknown. */ }
    const [country, city] = [place[0], place[1]].map((part) => String(part ?? '').slice(0, 100))
    this.sql.exec('INSERT INTO visits VALUES (?, ?, ?, ?, ?)', view, Date.now(), country!, city!, device(request.headers.get('User-Agent') ?? ''))
  }

  private startManagement(request: Request): Reply {
    const actor = this.actor(request)
    const credential = this.credential(request, actor)
    const now = Date.now()
    const media = isToken(credential) && this.one(
      "SELECT * FROM media WHERE credential_hash = ? AND status <> 'deleted' AND expires_at > ?", this.hash('credential', credential), now)
    if (!media) throw unauthenticated()
    const value = token()
    this.sql.exec('INSERT INTO grants (id, media_id, session, version, expires_at) VALUES (?, ?, ?, 1, ?)',
      this.hash('management', value), media.id!, actor.id, now + MANAGEMENT_SECONDS * SECOND)
    return {
      status: 200, data: this.mediaView(request, media), cookies: [setCookie(MANAGEMENT_COOKIE, value, MANAGEMENT_SECONDS)],
    }
  }
  private endManagement(request: Request): Reply {
    this.actor(request)
    this.sql.exec('DELETE FROM grants WHERE id = ?', this.hash('management', cookie(request, MANAGEMENT_COOKIE)))
    return { status: 204, cookies: [setCookie(MANAGEMENT_COOKIE, '', 0)] }
  }

  private mediaView(request: Request, media: Row) {
    return {
      media_id: media.id, kind: media.kind, status: media.status, bytes: media.size,
      created_at: iso(media.created_at), expires_at: iso(media.expires_at), version: media.version,
      links: this.sql.exec('SELECT * FROM links WHERE media_id = ? ORDER BY rowid', media.id!).toArray()
        .map((link) => ({ ...this.linkView(request, link), visits: this.visits('l.id', link.id!) })),
    }
  }
  private deleteMedia(request: Request, id: string): Reply {
    this.actor(request)
    const version = this.expectedVersion(request)
    const media = this.managed(request, id)
    if (media.version !== version) throw new ApiError(412, 'stale_version')
    this.remove(id)
    this.sql.exec('DELETE FROM visits WHERE view_id IN (SELECT v.id FROM views v JOIN links l ON l.id = v.link_id WHERE l.media_id = ?)', id)
    return { status: 202, data: { status: 'cancelled' } }
  }

  /** Ends all access at once. The objects are removed by the next alarm. */
  private remove(id: string): void {
    this.sql.exec(`UPDATE media SET status = 'deleted', deleted_at = ?, retry_at = 0, attempts = 0, version = version + 1
      WHERE id = ? AND status <> 'deleted'`, Date.now(), id)
    this.sql.exec(`UPDATE links SET status = 'revoked', version = version + 1
      WHERE media_id = ? AND status IN ('ready', 'viewing')`, id)
    this.sql.exec('DELETE FROM grants WHERE media_id = ?', id)
    this.cutStreams()
  }

  // ---- Share links

  /** The status follows the clock and not the alarm. */
  private linkStatus(link: Row): string {
    const now = Date.now()
    if (link.status === 'ready' || link.status === 'viewing') {
      if (link.burn_at !== null && Number(link.burn_at) <= now) return 'burned'
      if (Number(link.expires_at) <= now) return 'expired'
    }
    return String(link.status)
  }
  private linkView(request: Request, link: Row) {
    return {
      link_id: link.id, share_url: `${shareOrigin(request.url, this.env.SHARE_SUBDOMAIN)}/${String(link.code).length === 6 ? '' : 's/'}${link.code}`, status: this.linkStatus(link),
      has_password: link.password_hash !== null, expires_at: iso(link.expires_at), max_views: link.max_views,
      view_count: link.view_count, burn_after_seconds: link.burn_after, download_assistance: link.download === 1,
      version: link.version,
    }
  }

  private passwordHash(password: string): string {
    const salt = randomBytes(16)
    return `${salt.toString('base64url')}.${this.scrypt(password, salt).toString('base64url')}`
  }
  private passwordMatches(password: string, stored: SqlStorageValue): boolean {
    const [salt = '', expected = ''] = String(stored).split('.')
    return timingSafeEqual(this.scrypt(password, Buffer.from(salt, 'base64url')), Buffer.from(expected, 'base64url'))
  }
  private scrypt(password: string, salt: Uint8Array): Buffer {
    return scryptSync(password, salt, 32, { N: 16_384, r: 8, p: 5 })
  }

  private async createLink(request: Request, mediaId: string): Promise<Reply> {
    this.actor(request)
    const input = await readJson(request, {
      password: 'string?', expires_in_seconds: 'number?', max_views: 'number?', burn_after_seconds: 'number?', download_assistance: 'boolean?',
    }) as { password?: string | null, expires_in_seconds?: number | null, max_views?: number | null, burn_after_seconds?: number | null, download_assistance?: boolean }
    const media = this.managed(request, mediaId)
    const idempotency = this.idempotencyHash(request)
    const [password, seconds, burn] = [input.password ?? null, input.expires_in_seconds ?? null, input.burn_after_seconds ?? null]
    const maxViews = viewLimit(input.max_views ?? null, burn)
    if (seconds !== null && seconds < 60) throw invalid('invalid_expiry')
    if (password !== null) checkPassword(password)
    // The password is compared through its slow hash instead; a fast one must not be stored.
    const content = JSON.stringify([seconds, maxViews, burn, input.download_assistance ?? false, password !== null])

    const earlier = this.one('SELECT * FROM links WHERE media_id = ? AND idempotency_hash = ?', mediaId, idempotency)
    if (earlier) {
      const same = earlier.request === content && (password === null
        ? earlier.password_hash === null
        : earlier.password_hash !== null && this.passwordMatches(password, earlier.password_hash!))
      if (!same) throw conflict('idempotency_mismatch')
      return { status: 201, data: this.linkView(request, earlier) }
    }
    if (this.count('SELECT COUNT(*) FROM links WHERE media_id = ?', mediaId) >= MAX_LINKS) throw conflict('too_many_links')
    const link = this.one(
      `INSERT INTO links (id, media_id, code, password_hash, expires_at, burn_after, max_views, download, idempotency_hash, request)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *`,
      crypto.randomUUID(), mediaId, shareCode(), password === null ? null : this.passwordHash(password),
      this.linkExpiry(media, seconds), burn, maxViews, input.download_assistance ? 1 : 0, idempotency, content)!
    return { status: 201, data: this.linkView(request, link) }
  }

  /** A link never outlives its media. */
  private linkExpiry(media: Row, seconds: number | null): number {
    return Math.min(Number(media.expires_at), seconds === null ? Infinity : Date.now() + seconds * SECOND)
  }
  private ownLink(request: Request, id: string): { media: Row, link: Row } {
    const media = this.managed(request)
    const link = this.one('SELECT * FROM links WHERE id = ? AND media_id = ?', id, media.id!)
    if (!link) throw notFound()
    return { media, link }
  }

  /** Absent fields stay as they are, null removes a value. Every change ends running views. */
  private async changeLink(request: Request, id: string): Promise<Reply> {
    this.actor(request)
    const version = this.expectedVersion(request)
    const change = await readJson(request, {
      password: 'string?', expires_in_seconds: 'number?', max_views: 'number?', burn_after_seconds: 'number?', download_assistance: 'boolean?',
    }) as { password?: string | null, expires_in_seconds?: number | null, max_views?: number | null, burn_after_seconds?: number | null, download_assistance?: boolean | null }
    const { media, link } = this.ownLink(request, id)
    const seconds = change.expires_in_seconds ?? null
    if (seconds !== null && seconds < 60) throw invalid('invalid_expiry')
    if (typeof change.password === 'string') checkPassword(change.password)
    // A used or finished link is final: changing it must not give out another view.
    const used = link.max_views !== null && Number(link.view_count) >= Number(link.max_views)
    if (used || !['ready', 'viewing'].includes(this.linkStatus(link))) throw conflict('link_closed')
    if (link.version !== version) throw new ApiError(412, 'stale_version')

    const burn = change.burn_after_seconds === undefined ? link.burn_after as number | null : change.burn_after_seconds
    // Turning burning on replaces the earlier limit.
    const requested = change.max_views !== undefined ? change.max_views
      : change.burn_after_seconds ? null : link.max_views as number | null
    const maxViews = viewLimit(requested, burn)
    if (burn !== null && Number(link.view_count) > 0) throw conflict('link_already_viewed')
    if (maxViews !== null && maxViews <= Number(link.view_count)) throw invalid('invalid_max_views')
    const password = change.password === undefined ? link.password_hash!
      : change.password === null ? null : this.passwordHash(change.password)
    const changed = this.one(
      `UPDATE links SET password_hash = ?, expires_at = ?, burn_after = ?, max_views = ?, download = ?, version = version + 1
       WHERE id = ? RETURNING *`,
      password, seconds === null ? link.expires_at! : this.linkExpiry(media, seconds), burn, maxViews,
      (change.download_assistance ?? link.download === 1) ? 1 : 0, id)!
    this.cutStreams()
    return { status: 200, data: this.linkView(request, changed) }
  }

  /** Repeating is safe. A link that already ended keeps its final state. */
  private revokeLink(request: Request, id: string): Reply {
    this.actor(request)
    this.ownLink(request, id)
    this.sql.exec(`UPDATE links SET status = 'revoked', version = version + 1
      WHERE id = ? AND status IN ('ready', 'viewing')`, id)
    this.cutStreams()
    return { status: 204 }
  }

  // ---- Viewing

  private countShareRequest(request: Request): void {
    this.limit('share', this.client(request), Number(this.env.SHARE_REQUESTS_PER_MINUTE))
  }
  /** Unknown, ended and unpublished links look the same. */
  private openLink(code: string): Row {
    const now = Date.now()
    const link = isCode(code) && this.one(
      `SELECT l.*, m.expires_at AS media_expires_at FROM links l JOIN media m ON m.id = l.media_id
       WHERE l.code = ? AND ${HAS_VIEWS_LEFT} AND ${LINK_IS_LIVE}`, code, now, now, now)
    if (!link) throw notFound()
    return link
  }
  /** Distinguishes the cookies of several links in one browser without exposing the code. */
  private linkCookie(kind: 'grant' | 'view', code: string): string {
    return `__Host-sl_${kind}_${this.hash('link-cookie', code).slice(0, 12)}`
  }

  /** Safe for link previews: it spends no view and reveals nothing about the content. */
  private prompt(request: Request, code: string): Reply {
    this.countShareRequest(request)
    this.openLink(code)
    return { status: 200, data: { available: true } }
  }

  private async verify(request: Request, code: string): Promise<Reply> {
    const actor = this.actor(request)
    const { password } = await readJson(request, { password: 'string' }) as { password: string }
    this.countShareRequest(request)
    const link = this.openLink(code)
    if (link.password_hash === null) return { status: 200, data: { verified: true } }
    this.limit('password', `${link.id}:${actor.client}`, PASSWORD_ATTEMPTS)
    // Slows down distributed guessing while leaving room for many legitimate viewers.
    this.limit('password-link', String(link.id), PASSWORD_ATTEMPTS_PER_LINK)
    // Longer input can never match and would only cost time.
    if (password.length > 512 || !this.passwordMatches(password, link.password_hash!)) throw forbidden('wrong_password')
    const value = token()
    this.sql.exec('INSERT INTO grants VALUES (?, ?, ?, ?, ?, ?)', this.hash('grant', value), link.media_id!, link.id!,
      actor.id, link.version!, Date.now() + GRANT_SECONDS * SECOND)
    return {
      status: 200, data: { verified: true }, cookies: [setCookie(this.linkCookie('grant', code), value, GRANT_SECONDS)],
    }
  }

  /** Spends one view and fixes all deadlines, or returns the running view of the same browser. */
  private open(request: Request, code: string): Reply {
    const actor = this.actor(request)
    this.countShareRequest(request)
    const idempotency = this.idempotencyHash(request)
    const value = token()
    const cookies = [setCookie(this.linkCookie('view', code), value, VIEW_SECONDS)]
    const latest = this.latestView(actor, code)
    if (latest?.live) {
      // Covers a lost response: the new token replaces the earlier one.
      this.sql.exec('UPDATE views SET token_hash = ? WHERE id = ?', this.hash('view', value), latest.id!)
      return { status: 201, data: this.viewState(latest), cookies }
    }
    if (this.one(`SELECT 1 FROM views v JOIN links l ON l.id = v.link_id
      WHERE l.code = ? AND v.session = ? AND v.idempotency_hash = ?`, code, actor.id, idempotency)) throw ended()
    const link = this.openLink(code)
    const now = Date.now()
    if (link.password_hash !== null && !this.one(
      'SELECT 1 FROM grants WHERE id = ? AND link_id = ? AND session = ? AND version = ? AND expires_at > ?',
      this.hash('grant', cookie(request, this.linkCookie('grant', code))), link.id!, actor.id, link.version!, now)) {
      throw forbidden('password_required')
    }
    // The countdown starts once the content is visible. Until then the time for loading is limited.
    const burnAt = link.burn_after === null ? null : now + LOAD_SECONDS * SECOND
    const expiresAt = Math.min(now + VIEW_SECONDS * SECOND, Number(link.expires_at), Number(link.media_expires_at), burnAt ?? Infinity)
    this.sql.exec("UPDATE links SET view_count = view_count + 1, status = 'viewing', burn_at = ? WHERE id = ?", burnAt, link.id!)
    const { id } = this.one(`INSERT INTO views (link_id, session, token_hash, version, expires_at, idempotency_hash, alias)
      VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id`, link.id!, actor.id, this.hash('view', value), link.version!, expiresAt, idempotency,
    `V-${randomBytes(4).toString('hex').toUpperCase()}`)!
    this.recordVisit(request, id!)
    if (burnAt !== null) this.sql.exec('INSERT INTO loading VALUES (?)', id!)
    return { status: 201, data: this.viewState(this.latestView(actor, code)!), cookies }
  }

  /** The page reports that the content is visible. Only the first report counts and it can only shorten the view. */
  private startCountdown(request: Request, code: string): Reply {
    const actor = this.actor(request)
    const view = this.latestView(actor, code)
    if (!view) throw notFound()
    if (!view.live) throw ended()
    if (view.loading) {
      const burnAt = Math.min(Date.now() + Number(view.burn_after) * SECOND, Number(view.media_expires_at), Number(view.link_expires_at))
      this.sql.exec('DELETE FROM loading WHERE view_id = ?', view.id!)
      this.sql.exec('UPDATE links SET burn_at = ? WHERE id = ?', burnAt, view.link_id!)
      this.sql.exec('UPDATE views SET expires_at = ? WHERE id = ?', burnAt, view.id!)
      for (const stream of this.streams) if (stream.view === view.id) stream.endAt(burnAt)
    }
    return { status: 200, data: this.viewState(this.latestView(actor, code)!) }
  }

  private latestView(actor: Actor, code: string): Row | undefined {
    const now = Date.now()
    return this.one(`SELECT v.id, v.alias, v.expires_at, l.burn_at, l.download, m.kind, m.mime, m.width, m.height,
      l.id AS link_id, l.burn_after, l.expires_at AS link_expires_at, m.expires_at AS media_expires_at,
      EXISTS (SELECT 1 FROM loading WHERE view_id = v.id) AS loading,
      (v.version = l.version AND v.expires_at > ? AND ${LINK_IS_LIVE}) AS live
      FROM ${JOINED} WHERE l.code = ? AND v.session = ? ORDER BY v.id DESC LIMIT 1`, now, now, now, now, code, actor.id)
  }
  private viewState(view: Row) {
    return {
      viewer_alias: view.alias, server_now: iso(Date.now()), expires_at: iso(view.expires_at),
      burn_at: view.burn_at === null ? null : iso(view.burn_at),
      // Set until the countdown starts; the deadlines above then only limit the loading.
      burn_pending_seconds: view.loading ? view.burn_after : null, kind: view.kind, mime: view.mime,
      // Unknown for videos, because they are not decoded.
      width: view.width, height: view.height, download_assistance: view.download === 1,
    }
  }
  /** Asking never extends the view. */
  private viewSession(request: Request, code: string): Reply {
    const actor = this.visitor(request)
    this.countShareRequest(request)
    const view = this.latestView(actor, code)
    if (!view) throw notFound()
    if (!view.live) throw ended()
    return { status: 200, data: this.viewState(view) }
  }

  /** Sends the media and cuts the transfer when access ends. */
  private async stream(request: Request, code: string): Promise<Response> {
    const actor = this.visitor(request)
    const value = cookie(request, this.linkCookie('view', code))
    if (!isCode(code) || !isToken(value)) throw unauthenticated()
    const now = Date.now()
    const view = this.one(`SELECT v.id, v.expires_at, m.object_key, m.mime, m.bytes, l.download FROM ${JOINED}
      WHERE v.token_hash = ? AND v.session = ? AND l.code = ? AND v.version = l.version AND v.expires_at > ? AND ${LINK_IS_LIVE}`,
    this.hash('view', value), actor.id, code, now, now, now, now)
    if (!view) throw ended()
    const length = Number(view.bytes)
    // No validators are sent, so a conditional range can never match.
    const range = selectRange(request.headers.has('If-Range') ? null : request.headers.get('Range'), length, RANGE_BYTES)
    if (range === 'unsatisfiable') {
      return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${length}` } })
    }
    const own = [...this.streams].filter((stream) => stream.view === view.id).length
    if (own >= MAX_STREAMS_PER_VIEW || this.streams.size >= MAX_STREAMS) throw new ApiError(429, 'rate_limited', 1)

    const { first, last, partial } = range
    const size = last - first + 1
    const pipe = new FixedLengthStream(size)
    const writer = pipe.writable.getWriter()
    let reader: ReadableStreamDefaultReader<Uint8Array> | undefined
    let stopped = false
    const stop = () => {
      if (stopped) return
      stopped = true
      clearTimeout(timer)
      this.streams.delete(stream)
      writer.abort(new Error('Access ended')).catch(() => undefined)
      reader?.cancel().catch(() => undefined)
    }
    let timer = setTimeout(stop, Number(view.expires_at) - now)
    const endAt = (time: number) => {
      clearTimeout(timer)
      timer = setTimeout(stop, time - Date.now())
    }
    const stream: Stream = { view: Number(view.id), stop, endAt }
    this.streams.add(stream)

    let object: R2ObjectBody | null
    try {
      object = await this.env.MEDIA.get(String(view.object_key), { range: { offset: first, length: size } })
    } catch (error) {
      stop()
      throw error
    }
    if (stopped) {
      await object?.body.cancel()
      throw ended()
    }
    if (!object) {
      stop()
      throw new ApiError(503, 'unavailable')
    }
    const source = reader = object.body.getReader()
    const send = async () => {
      try {
        for (;;) {
          const { done, value: chunk } = await source.read()
          if (stopped) return
          if (done) break
          await writer.write(chunk)
        }
        await writer.close()
      } catch { /* The viewer left or access ended. */ } finally {
        stop()
      }
    }
    this.ctx.waitUntil(send())
    // Some mobile browsers only save a file when the server says so.
    const saving = view.download === 1 && new URL(request.url).searchParams.has('download')
    const extension = String(view.mime).split('/')[1]!.replace('jpeg', 'jpg').replace('quicktime', 'mov')
    const headers = new Headers({
      'Content-Type': String(view.mime), 'Accept-Ranges': 'bytes', 
      'Content-Disposition': saving ? `attachment; filename="securelink.${extension}"` : 'inline',
    })
    if (partial) headers.set('Content-Range', `bytes ${first}-${last}/${length}`)
    return new Response(pipe.readable, { status: partial ? 206 : 200, headers })
  }

  /** Stops the transfers whose view is no longer valid. Called after every change that can end one. */
  private cutStreams(): void {
    if (!this.streams.size) return
    const now = Date.now()
    const live = new Set(this.sql.exec(`SELECT v.id FROM ${JOINED}
      WHERE v.version = l.version AND v.expires_at > ? AND ${LINK_IS_LIVE}`, now, now, now, now).toArray().map((row) => row.id))
    for (const stream of [...this.streams]) if (!live.has(stream.view)) stream.stop()
  }

  // ---- Reports

  /** The answer does not reveal whether the link exists. */
  private async report(request: Request, code: string, requestId: string): Promise<Reply> {
    const actor = this.actor(request)
    const input = await readJson(request, { category: 'string', description: 'string' }) as { category: string, description: string }
    if (!CATEGORIES.includes(input.category)) throw new ApiError(400, 'invalid_json')
    this.limit('report', actor.id, 5, HOUR)
    this.limit('report', actor.client, 30, HOUR)
    const description = input.description.trim()
    if (!description || [...description].length > 2000 || /[^\P{Cc}\r\n]/u.test(description)) throw invalid('invalid_description')
    const receipt = crypto.randomUUID()
    // Finished links count too: the content may still exist.
    const link = isCode(code) && this.one('SELECT id, media_id FROM links WHERE code = ?', code)
    if (link) {
      const urgent = URGENT.includes(input.category)
      this.sql.exec('INSERT INTO reports VALUES (?, ?, ?, ?, ?, ?)', receipt, link.id!, link.media_id!, input.category, description, Date.now())
      if (urgent && this.one(`UPDATE media SET status = 'review', version = version + 1
        WHERE id = ? AND status = 'ready' AND approved = 0 RETURNING id`, link.media_id!)) {
        this.sql.exec("UPDATE links SET version = version + 1 WHERE media_id = ? AND status IN ('ready', 'viewing')", link.media_id!)
        this.cutStreams()
      }
      console[urgent ? 'error' : 'info']({ event: 'report_received', request_id: requestId, report: receipt, category: input.category })
    }
    return { status: 202, data: { receipt } }
  }

  // ---- Background work

  /** Requests compare deadlines themselves, so access never depends on this running in time. */
  override async alarm(): Promise<void> {
    this.closeFinished()
    for (const media of this.sql.exec("SELECT * FROM media WHERE status = 'processing' AND retry_at <= ?", Date.now()).toArray()) {
      await this.process(media)
    }
    for (const media of this.sql.exec(
      "SELECT * FROM media WHERE status IN ('deleted', 'rejected') AND stored = 1 AND retry_at <= ?", Date.now()).toArray()) {
      try {
        await this.env.MEDIA.delete([media.upload_key, media.object_key].filter((key) => key !== null) as string[])
        this.sql.exec('UPDATE media SET stored = 0 WHERE id = ?', media.id!)
      } catch {
        console.error({ event: 'deletion_failed', media: media.id! })
        this.sql.exec('UPDATE media SET retry_at = ? WHERE id = ?', Date.now() + MINUTE, media.id!)
      }
    }
    this.purge()
    // At least a second away, so that a mistake cannot turn into a busy loop.
    await this.arrange(Date.now() + SECOND)
  }

  private closeFinished(): void {
    const now = Date.now()
    this.sql.exec("UPDATE links SET status = 'burned' WHERE status IN ('ready', 'viewing') AND burn_at <= ?", now)
    this.sql.exec("UPDATE links SET status = 'expired' WHERE status IN ('ready', 'viewing') AND expires_at <= ?", now)
    // All views are used and nobody is watching any more.
    this.sql.exec(`UPDATE links SET status = 'expired' WHERE status = 'viewing' AND burn_at IS NULL AND view_count >= max_views
      AND NOT EXISTS (SELECT 1 FROM views v WHERE v.link_id = links.id AND v.version = links.version AND v.expires_at > ?)`, now)
    // Media goes with its last link. Links that the owner revoked do not count as an ending.
    for (const { id } of this.sql.exec(`SELECT m.id FROM media m WHERE m.status <> 'deleted' AND (m.expires_at <= ?
      OR (m.status = 'pending' AND m.upload_expires_at <= ?)
      OR (EXISTS (SELECT 1 FROM links l WHERE l.media_id = m.id AND l.status IN ('burned', 'expired'))
        AND NOT EXISTS (SELECT 1 FROM links l WHERE l.media_id = m.id AND l.status IN ('ready', 'viewing'))))`, now, now).toArray()) {
      this.remove(String(id))
    }
  }

  private async process(media: Row): Promise<void> {
    const id = media.id!
    const source = String(media.upload_key)
    // Recorded before it is written, so a crash cannot leave an unknown object behind.
    const target = String(media.object_key ?? `media/${crypto.randomUUID()}`)
    this.sql.exec('UPDATE media SET object_key = ?, attempts = attempts + 1 WHERE id = ?', target, id)
    try {
      const { width, height, bytes, key } = await this.clean(source, target, String(media.mime))
      // Cancelled meanwhile: the deletion that follows in the same alarm removes the objects.
      this.sql.exec(`UPDATE media SET status = 'ready', version = version + 1, object_key = ?, width = ?, height = ?, bytes = ?
        WHERE id = ? AND status = 'processing'`, key, width, height, bytes, id)
      if (key !== source) await this.env.MEDIA.delete(source)
    } catch (error) {
      const refused = error instanceof InvalidMedia
      if (refused || Number(media.attempts) + 1 >= PROCESS_ATTEMPTS) {
        if (!refused) console.error({ event: 'processing_given_up', media: id })
        this.sql.exec("UPDATE media SET status = 'rejected', version = version + 1, retry_at = 0 WHERE id = ? AND status = 'processing'", id)
      } else {
        console.warn({ event: 'processing_failed', media: id, type: error instanceof Error ? error.name : 'unknown' })
        this.sql.exec('UPDATE media SET retry_at = ? WHERE id = ?', Date.now() + 5 * SECOND * 2 ** Number(media.attempts), id)
      }
    }
  }

  private async clean(source: string, target: string, mime: string):
  Promise<{ key: string, bytes: number, width: number | null, height: number | null }> {
    const object = await this.env.MEDIA.get(source, mime === 'video/webm' ? { range: { offset: 0, length: 64 } } : undefined)
    if (!object) throw new Error('missing object')
    const httpMetadata = { contentType: mime }
    if (mime.startsWith('image/')) {
      const image = cleanImage(new Uint8Array(await object.arrayBuffer()), mime)
      await this.env.MEDIA.put(target, image.bytes, { httpMetadata })
      return { key: target, bytes: image.bytes.length, width: image.width, height: image.height }
    }
    const video = { bytes: object.size, width: null, height: null }
    if (mime === 'video/webm') {
      if (!isWebm(new Uint8Array(await object.arrayBuffer()))) throw new InvalidMedia()
      return { key: source, ...video }
    }
    const pipe = new FixedLengthStream(object.size)
    const writer = pipe.writable.getWriter()
    const copy = cleanVideo(object.body, (chunk) => writer.write(chunk))
      .then(() => writer.close(), async (error: unknown) => {
        await writer.abort(error).catch(() => undefined)
        throw error
      })
    const [copied, stored] = await Promise.allSettled([copy, this.env.MEDIA.put(target, pipe.readable, { httpMetadata })])
    // The storage error is a mere consequence when the content was refused.
    for (const result of [copied, stored]) if (result.status === 'rejected') throw result.reason
    return { key: target, ...video }
  }

  private purge(): void {
    const now = Date.now()
    for (const table of ['sessions', 'grants']) this.sql.exec(`DELETE FROM ${table} WHERE expires_at <= ?`, now)
    this.sql.exec('DELETE FROM loading WHERE NOT EXISTS (SELECT 1 FROM views WHERE id = view_id AND expires_at > ?)', now)
    this.sql.exec('DELETE FROM limits WHERE resets_at <= ?', now)
    this.sql.exec('DELETE FROM reports WHERE created_at <= ?', now - REPORT_RETENTION)
    // Kept for a day, so that a viewer still learns that the view has ended.
    const gone = "SELECT id FROM media WHERE status = 'deleted' AND stored = 0 AND deleted_at <= ?"
    this.sql.exec(`DELETE FROM views WHERE link_id IN (SELECT id FROM links WHERE media_id IN (${gone}))`, now - DAY)
    this.sql.exec('DELETE FROM visits WHERE view_id NOT IN (SELECT id FROM views)')
    this.sql.exec(`DELETE FROM links WHERE media_id IN (${gone})`, now - DAY)
    this.sql.exec(`DELETE FROM media WHERE id IN (${gone})`, now - DAY)
  }

  /** Sets the alarm to the next moment at which there is something to do. */
  private async arrange(earliest = Date.now()): Promise<void> {
    const times = [
      "SELECT MIN(retry_at) FROM media WHERE status = 'processing' OR (status IN ('deleted', 'rejected') AND stored = 1)",
      "SELECT MIN(upload_expires_at) FROM media WHERE status = 'pending'",
      "SELECT MIN(expires_at) FROM media WHERE status <> 'deleted'",
      `SELECT MIN(deleted_at) + ${DAY} FROM media WHERE status = 'deleted' AND stored = 0`,
      "SELECT MIN(MIN(expires_at, COALESCE(burn_at, expires_at))) FROM links WHERE status IN ('ready', 'viewing')",
      // Links whose views are used up end together with their last viewer.
      `SELECT MIN(COALESCE((SELECT MAX(v.expires_at) FROM views v WHERE v.link_id = l.id AND v.version = l.version), 0))
       FROM links l WHERE l.status = 'viewing' AND l.burn_at IS NULL AND l.view_count >= l.max_views`,
      `SELECT MIN(expires_at) + ${HOUR} FROM sessions`,
      `SELECT MIN(created_at) + ${REPORT_RETENTION} FROM reports`,
    ].map((query) => Object.values(this.one(query)!)[0]).filter((time) => time !== null)
    if (!times.length) return
    const next = Math.min(...times.map(Number))
    const at = Math.max(next, earliest)
    const current = await this.ctx.storage.getAlarm()
    if (current === null || at < current || current < Date.now()) await this.ctx.storage.setAlarm(at)
  }
}
