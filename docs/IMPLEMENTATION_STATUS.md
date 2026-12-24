# 實作狀態

更新：2026-12-24。**Phase 1 與 Phase 2 的程式已實作並在本機測試；CI 尚未驗證，R2 與正式 Turnstile 未驗證。目前可以匿名上傳與管理，但還不能分享或觀看，不得公開部署。**

## 已完成並驗證

| 項目 | 內容 | 證據 |
|---|---|---|
| 基礎設施 | 設定與機密、`/ready`、request ID、migration、任務佇列、Compose、最小權限、網路隔離 | 單元、整合測試、stack smoke |
| API 格式 | 成功 `{data, request_id}`、錯誤 `{error, request_id}`；拒絕未知欄位、JSON 上限 16 KiB；OpenAPI 與程式不一致時測試失敗 | api 測試 |
| 匿名准入 | 匿名 Session（HttpOnly、Secure、SameSite=Strict、`__Host-`）、同源檢查、CSRF、邀請碼、Turnstile、限流；Redis 失效時拒絕 | api、整合測試、Playwright |
| 上傳（T01、T03） | 簽名網址只接受申報的大小與型別、不可覆寫；完成後以條件複製封存；同時完成只產生一筆任務 | 整合測試、Playwright |
| 冪等 | init 回應遺失時可重試，回同一筆上傳並換發管理憑證，舊憑證立即失效 | 整合測試 |
| 配額（T37 部分） | 每日、總容量、佇列上限；8 個並行請求不超限 | 整合測試 |
| 管理（T07、T08） | 憑證 256-bit、只存 hash、只在畫面顯示一次；不能存取他人媒體；刪除需 If-Match | 整合測試、Playwright |
| 清理（T28、T29 部分） | 到期、放棄、取消後由 Worker 刪除物件；儲存失效可重試；保全中的媒體不刪 | 整合測試、stack smoke |
| Log | 分享路徑與簽名網址不出現在 log；DB 錯誤只記編號 | stack smoke |
| 供應鏈 | cargo-deny、npm audit、5 個自建映像掃描、CycloneDX SBOM（`.cache/sbom`） | `check-supply-chain.ps1` |
| 備份還原（T35，資料庫部分） | 加密備份、刪除與保全帳本；還原後刪除、下架、焚毀的內容不復活，Session 與連結全撤銷；遭竄改的備份、過舊帳本、未知保全都會拒絕 | `drill-restore.ps1` |

## 測試命令與結果（2026-12-24，Windows 11、Docker Desktop）

| 命令 | 結果 |
|---|---|
| `pwsh scripts/check-foundation.ps1` | 通過，24 項單元測試 |
| `pwsh scripts/test-integration.ps1` | 通過，16 項（需要網路：Turnstile 測試金鑰由 Cloudflare 驗證） |
| `pwsh scripts/smoke-api.ps1`、`pwsh scripts/smoke-stack.ps1` | 通過 |
| `cd frontend; npm test; npm run build` | 通過，11 項 |
| `cd frontend; npm run test:e2e` | 通過，6 項；只測 Chromium 桌面與手機尺寸 |
| `pwsh scripts/check-supply-chain.ps1` | 通過；只擋「高／嚴重且已有修補」的弱點 |
| `pwsh scripts/drill-restore.ps1` | 通過 |

掃描結果只代表當天資料庫內容，第三方映像（MySQL、Redis、SeaweedFS、ClamAV）未掃描。

## 尚未完成
- `.github/workflows/ci.yml` 已撰寫，尚未在 GitHub 驗證通過。
- R2 相容性：簽名大小、If-None-Match、條件複製只在 SeaweedFS 測過。
- 正式 Turnstile 金鑰：hostname 與 action 檢查只有單元測試；token 單次使用只測到 Redis 層。
- 瀏覽器只測 Chromium；Firefox、WebKit 未測。
- 備份排程、異地保存、還原後的物件清單比對，以及 RPO／RTO 實測。
- Phase 3 媒體處理、Phase 4 分享與觀看、Phase 5 檢舉與後台、Phase 6 負載測試。

## 已知限制
- 上傳完成後停在「等待安全檢查」：尚無掃描與轉檔，媒體不會公開。
- `UPLOAD_ENABLED` 與 `PUBLIC_UPLOAD_ENABLED` 預設 false。開發 Compose 為了測試開啟前者，只綁 127.0.0.1 且需邀請碼。
- Docker Desktop 上所有來源位址相同，開發環境的每 IP 限額實際上是全體共用。
- 開發環境的內部連線：MySQL 要求 TLS 但不驗證憑證，Redis 與 S3 為明文。正式環境須另行設計。
- 法律審閱、檢舉處理與保全能力未就緒，不得開放公開上傳。
