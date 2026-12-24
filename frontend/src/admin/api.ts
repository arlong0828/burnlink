import axios, { AxiosError } from 'axios'
import { ApiError } from '../api'

export interface AdminSession { role: 'reviewer' | 'administrator', csrf_token: string }
export interface Page<T> { items: T[], next_cursor: number | null }
export interface MediaItem {
  media_id: string
  kind: 'image' | 'video'
  status: string
  moderation_status: string
  deletion_status: string
  decision_reason: string | null
  bytes: number
  created_at: string
  expires_at: string
  version: number
  open_reports: number
  held: boolean
  restricted: boolean
  has_preview: boolean
}
export interface ReportItem {
  report_id: string
  media_id: string | null
  category: string
  description: string
  status: 'new' | 'triaged' | 'actioned' | 'dismissed'
  created_at: string
  resolved_at: string | null
  version: number
}
export interface HoldItem {
  hold_id: string
  media_id: string
  case_id: string
  status: 'active' | 'released'
  authority_reference: string
  legal_basis: string
  scope: string
  reason: string
  review_at: string
  retain_until: string
  version: number
}
export interface EventItem {
  event_type: string
  severity: 'info' | 'warning' | 'critical'
  request_id: string | null
  details: Record<string, unknown>
  created_at: string
}
export interface NewHold {
  case_id: string
  authority_reference: string
  legal_basis: string
  scope: string
  reason: string
  review_in_days: number
  retain_days: number
}

const client = axios.create({ baseURL: '/api/v1/admin', timeout: 20_000 })
// Memory only; a reload asks for it again.
let csrf = ''

async function unwrap<T>(request: Promise<{ data: { data: T } }>): Promise<T> {
  try {
    return (await request).data.data
  } catch (error) {
    if (!(error instanceof AxiosError)) throw error
    throw new ApiError(error.response?.data?.error?.code ?? 'network')
  }
}
function change<T>(method: 'post' | 'patch', url: string, body?: unknown, version?: number): Promise<T> {
  const headers: Record<string, string> = { 'X-CSRF-Token': csrf }
  if (version !== undefined) headers['If-Match'] = `"${version}"`
  return unwrap(client.request({ method, url, data: body, headers }))
}

export async function loadSession(): Promise<AdminSession> {
  const session = await unwrap<AdminSession>(client.get('/auth/session'))
  csrf = session.csrf_token
  return session
}
export async function startLogin(): Promise<string> {
  return (await unwrap<{ authorization_url: string }>(client.post('/auth/login'))).authorization_url
}
export const logout = () => client.post('/auth/logout', undefined, { headers: { 'X-CSRF-Token': csrf } })

type Filters = Record<string, string | number | undefined>
export const list = <T>(path: 'media' | 'reports' | 'legal-holds' | 'security-events', params: Filters) =>
  unwrap<Page<T>>(client.get(`/${path}`, { params }))

export const updateReport = (report: ReportItem, status: string, reason: string) =>
  change('patch', `/reports/${report.report_id}`, { status, reason }, report.version)
export const reviewMedia = (media: MediaItem, decision: 'approve' | 'reject', reason: string) =>
  change('post', `/media/${media.media_id}/review`, { decision, reason }, media.version)
export const takeDown = (media: MediaItem, reason: string) =>
  change('post', `/media/${media.media_id}/takedown`, { reason })
export const createHold = (media: MediaItem, hold: NewHold) =>
  change('post', `/media/${media.media_id}/legal-holds`, hold)
export const releaseHold = (hold: HoldItem, reason: string) =>
  change('post', `/legal-holds/${hold.hold_id}/release`, { reason }, hold.version)

export async function preview(mediaId: string): Promise<Blob> {
  try {
    return (await client.get(`/media/${mediaId}/preview`, { responseType: 'blob' })).data
  } catch {
    throw new ApiError('preview_failed')
  }
}
