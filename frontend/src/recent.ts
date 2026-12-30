/**
 * Uploads this browser can still manage. The credential is stored on purpose, so that the
 * uploader can come back; whoever uses the same browser can therefore manage them too.
 */
export interface Recent {
  name: string
  uploaded_at: string
  media_expires_at: string
  upload_id: string
  management_credential: string
  /** A small JPEG as base64. It never leaves this device. */
  thumbnail?: string
}
const KEY = 'recent-uploads'
const MAX = 20
// The server keeps the list of views for about a day after the content has ended.
const KEPT_AFTER_END = 86_400_000

export function current(entries: Recent[], now = Date.now()): Recent[] {
  return entries.filter((entry) => Date.parse(entry.media_expires_at) + KEPT_AFTER_END > now).slice(0, MAX)
}
export function loadRecent(): Recent[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(KEY) ?? '[]')
    return Array.isArray(stored) ? current(stored as Recent[]) : []
  } catch {
    return []
  }
}
/** Reads again before writing, because another tab may have added something. Returns the new list. */
function change(edit: (entries: Recent[]) => Recent[]): Recent[] {
  const entries = current(edit(loadRecent()))
  try {
    if (entries.length) localStorage.setItem(KEY, JSON.stringify(entries))
    else localStorage.removeItem(KEY)
  } catch { /* Storage is full or blocked: the open page still works. */ }
  return loadRecent()
}
export const addRecent = (entry: Recent) => change((entries) => [entry, ...entries])
export const setThumbnail = (credential: string, thumbnail: string) =>
  change((entries) => entries.map((entry) => entry.management_credential === credential ? { ...entry, thumbnail } : entry))
export const dropRecent = (credential: string) =>
  change((entries) => entries.filter((entry) => entry.management_credential !== credential))
export const clearRecent = () => change(() => [])
