import { ApiError } from '../api'
import { errorMessage } from '../messages'

const errors: Record<string, string> = {
  unauthenticated: '登入已到期，請重新登入。',
  administrator_required: '這項操作需要管理員權限。',
  stale_version: '資料剛剛有變動，請重新整理後再確認。',
  not_processed: '安全處理尚未完成，不能核准。',
  not_in_review: '這項內容已不在待審狀態。',
  already_removed: '這項內容已下架。',
  deletion_started: '檔案已開始刪除，無法保證完整保全。請記錄現況並人工處理。',
  hold_exists: '這項內容已有相同案號的保全。',
  already_released: '這筆保全已解除。',
  invalid_text: '請確認每個欄位都已填寫，且沒有換行或過長。',
  invalid_period: '覆核天數不能超過保全天數，且最長 3650 天。',
  invalid_transition: '這筆檢舉的狀態已變更，請重新整理。',
  not_found: '找不到資料，或後台尚未啟用。',
  preview_failed: '無法載入預覽圖。',
}
export function adminError(error: unknown): string {
  return (error instanceof ApiError && errors[error.code]) || errorMessage(error)
}

export const labels: Record<string, string> = {
  illegal: '違法內容', nonconsensual: '未經同意的私密影像', child_safety: '兒少安全',
  malware: '惡意程式', copyright: '侵害著作權', other: '其他',
  new: '未處理', triaged: '處理中', actioned: '已處置', dismissed: '不成立',
  pending: '等待上傳', processing: '安全處理中', review: '待審', ready: '已公開', rejected: '已拒絕',
  delete_pending: '已下架，等待刪除', deleting: '刪除中', deleted: '已刪除',
  active: '保全中', released: '已解除',
  info: '一般', warning: '注意', critical: '緊急',
  report_received: '收到檢舉', admin_login: '後台登入', admin_login_refused: '後台登入被拒',
}
export const label = (key: string) => labels[key] ?? key

export const urgent = (category: string) => category === 'nonconsensual' || category === 'child_safety'

/** Deletion outweighs publication: removed media is never "public". */
export function mediaState(media: { status: string, deletion_status: string }): string {
  return label(media.deletion_status === 'active' ? media.status : media.deletion_status)
}
