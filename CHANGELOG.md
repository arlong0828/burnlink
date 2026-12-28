# Changelog

## Unreleased — Phase 0（2026-12-24）
- 加入風險分流、通知下架與法律保全設計；不逐件人工預審，新增 T40–44 驗收要求。
- 建立產品、架構、資料庫、API、安全、STRIDE、媒體管線、即焚、隱私、審核、測試、部署與開發路線規格。
- 記錄技術限制、候選技術選型、環境盤點與待確認決策。
- 建立專案協作規範與設定契約；尚未實作或部署應用程式。

## Unreleased — Phase 1（2026-12-24，進行中）
- 新增 infrastructure 與 media-worker crate、`securelink-migrate`、完整資料表 migration 與逐服務資料庫授權。
- `/ready` 改為真實檢查 MySQL 與 Redis；API 必須設定 `DATABASE_URL`、`REDIS_URL`（或 `_FILE`）才會啟動。
- 新增持久任務佇列（lease、fencing、退避、過期復原），並修正小資料量時併發領取會漏任務的問題。
- 新增 Compose development profile、開發機密產生、整合測試與 stack smoke 腳本。

## Unreleased — Phase 2（2026-12-24，進行中）
- 新增匿名上傳：匿名 Session、CSRF、Turnstile、邀請碼、限流、每日與全域配額、簽名直傳、封存、取消、冪等重試。
- 新增管理憑證（只顯示一次、只存 hash）、管理 Session、查看與刪除媒體。
- Worker 開始處理到期、放棄的上傳與實體刪除；法律保全中的媒體不會被刪除。
- 統一 API 回應與錯誤格式，新增 `docs/openapi.json` 與漂移測試。
- API 與 Worker 需要更多必要設定，見 `.env.example`。
- 前端新增上傳頁與管理頁，移除 Vite 範本檔與未使用的 pinia；新增單元與 Playwright 測試。
- 新增 CI 設定、cargo-deny、映像掃描與 SBOM；更新基底映像以修補已知弱點。
- 新增加密備份、刪除帳本匯出、還原腳本與還原演練。

## Unreleased — Phase 3 至 5（2026-12-24，進行中）
- Worker 新增 ClamAV 掃描、沙箱內解碼與重新編碼、去除中繼資料、浮水印與縮圖；處理完成後刪除原始檔。
- 新增多分享連結、密碼、觀看次數、閱後即焚、安全串流與觀看頁。
- 新增匿名檢舉與 OIDC 管理後台（預設關閉），含審核、下架、法律保全與稽核。
- 新增個人模式 `PERSONAL_MODE`。
- 修正：多人同時觀看時，串流會因資料庫檢查過慢而被誤切斷。
- 修正：掃描器短暫不可用或病毒碼過舊時，上傳會用完重試次數而永久卡住；現在會等掃描器恢復再處理。
- 修正：Linux 主機上 MySQL 初始化失敗；Windows 換行字元使 ClamAV 無法啟動。
- 移除 `check-foundation.ps1` 與 `smoke-api.ps1`，內容已由 CI 與其他測試涵蓋。
- 儲存服務連線失敗時會留下記錄（不含網址）。
- 上傳時即可設定觀看限制與密碼，完成後直接顯示分享連結；管理憑證改為之後需要管理時才使用。
