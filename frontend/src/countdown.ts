import type { View } from './api'

/**
 * Milliseconds until access ends, measured from the moment the request was sent. Only the
 * distance between two server times is used, so a wrong local clock changes nothing, and
 * counting from the request keeps the display on the early side.
 */
export function endsAt(view: Pick<View, 'server_now' | 'expires_at'>, requestedAt: number): number {
  return requestedAt + Date.parse(view.expires_at) - Date.parse(view.server_now)
}

export function formatRemaining(milliseconds: number): string {
  const seconds = Math.max(0, Math.ceil(milliseconds / 1000))
  return seconds < 60 ? `${seconds} 秒` : `${Math.floor(seconds / 60)} 分 ${String(seconds % 60).padStart(2, '0')} 秒`
}
