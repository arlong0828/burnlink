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
  unauthenticated: '管理憑證無效、已到期，或內容已刪除。',
  not_found: '找不到這項內容。',
  stale_version: '內容狀態剛剛有變動，已重新載入，請再確認一次。',
  upload_failed: '檔案傳送中斷，請再試一次。',
  upload_expired: '上傳時間已過，請重新上傳。',
  upload_cancelled: '這次上傳已取消。',
}

export function errorMessage(error: unknown): string {
  const code = error instanceof ApiError ? error.code : ''
  return errors[code] ?? '發生未預期的問題，請再試一次。'
}

export const statusText: Record<string, string> = {
  awaiting_upload: '等待上傳',
  pending: '等待上傳',
  processing: '等待安全檢查',
  in_review: '人工審查中',
  review: '人工審查中',
  ready: '可以分享',
  rejected: '未通過檢查，不會公開',
  cancelled: '已取消',
}

export function formatBytes(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`
  if (bytes < 1_000_000) return `${Math.round(bytes / 1000)} KB`
  return `${Number((bytes / 1_000_000).toFixed(1))} MB`
}
export function formatTime(value: string): string {
  return new Date(value).toLocaleString('zh-TW', { dateStyle: 'medium', timeStyle: 'short' })
}
