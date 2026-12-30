import { ApiError } from './api'

const errors: Record<string, string> = {
  network: '連不上伺服器，請檢查網路後再試一次。',
  unavailable: '服務暫時無法使用，請稍後再試。',
  timeout: '伺服器回應逾時，請再試一次。',
  uploads_disabled: '目前暫停接受新的上傳，請稍後再試。',
  rate_limited: '操作次數過多，請稍後再試。',
  invalid_invite: '邀請碼不正確。',
  challenge_failed: '人機驗證沒有通過，請重新驗證。',
  too_large: '檔案超過大小上限。',
  empty_file: '這個檔案是空的。',
  unsupported_type: '不支援這種檔案格式。',
  invalid_expiry: '保存期限超出允許範圍。',
  unauthenticated: '內容已到期或已刪除。',
  not_found: '找不到這項內容。',
  stale_version: '內容狀態剛剛有變動，已重新載入，請再確認一次。',
  invalid_description: '請填寫說明，最多 2000 字。',
  upload_failed: '檔案傳送中斷，請再試一次。',
  upload_expired: '上傳時間已過，請重新上傳。',
  upload_cancelled: '這次上傳已取消。',
  password_required: '請輸入觀看密碼。',
  wrong_password: '密碼不正確。',
  session_ended: '觀看時間已結束。',
  link_closed: '這個連結已用完或已結束，不能再修改。',
  link_already_viewed: '已經有人看過，不能再改成閱後即焚。',
  too_many_links: '這項內容的連結數量已達上限。',
  invalid_max_views: '觀看次數必須大於目前已使用的次數。',
  invalid_password: '密碼需要 8 到 128 個字元。',
}

export function errorMessage(error: unknown): string {
  const code = error instanceof ApiError ? error.code : ''
  return errors[code] ?? '發生未預期的問題，請再試一次。'
}

export const statusText: Record<string, string> = {
  awaiting_upload: '等待上傳',
  pending: '等待上傳',
  processing: '檢查中，稍後就能開啟',
  in_review: '人工審查中',
  review: '人工審查中',
  ready: '可以分享',
  rejected: '檔案無法使用',
  cancelled: '內容已刪除或已焚毀',
}

export const linkStatusText: Record<string, string> = {
  ready: '尚未觀看',
  viewing: '使用中',
  burned: '已焚毀',
  expired: '已結束',
  revoked: '已停用',
}

export function formatBytes(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`
  if (bytes < 1_000_000) return `${Math.round(bytes / 1000)} KB`
  return `${Number((bytes / 1_000_000).toFixed(1))} MB`
}
export function formatTime(value: string): string {
  return new Date(value).toLocaleString('zh-TW', { dateStyle: 'medium', timeStyle: 'short' })
}

const regions = new Intl.DisplayNames('zh-TW', { type: 'region' })
/** An estimate from the address. XX and T1 stand for unknown places and the Tor network. */
export function placeName(country: string, city: string): string {
  if (!/^[A-Z]{2}$/.test(country) || country === 'XX') return '位置不明'
  return [regions.of(country) ?? country, city].filter(Boolean).join(' ')
}
