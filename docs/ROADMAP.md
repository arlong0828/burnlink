# 開發路線與驗收

| 階段 | 任務 | 完成門檻 |
|---|---|---|
| 0 | 盤點、PRD、架構、資料字典、API、安全、STRIDE、即焚、隱私、審核、測試與部署規格 | 文件完整性檢查、列明待確認事項、使用者審閱後才能進 Phase 1 |
| 1 | Cargo 六 crates、Vue 工具鏈、SQL migration、Redis、設定與錯誤、request ID、health、Compose、CI、OpenAPI | 編譯/lint/unit、真 DB migrations、readiness/故障、compose smoke；鎖定版本與依賴稽核 |
| 2 | Turnstile、匿名准入、quota、直傳、封存、管理 token、進度取消 | T01/03/07/08/26/29/37；R2 大小與重放防護 gate |
| 3 | ClamAV、格式解碼、FFmpeg/image、metadata、靜態浮水印、lease/fencing、審核 | T02–06/24–25/27–29/36；未審核不可 ready |
| 4 | 多連結、Argon2、Session、原子首看、即焚、gateway/Range、動態浮水印 | T09–21/30–32；100 並行精確一個成功、活動串流截止 |
| 5 | headers、abuse、檢舉、OIDC/MFA、RBAC、admin dashboard、audit | T22–23/26/33–34/38；審核營運可用 |
| 6 | 完整 E2E/security/load、audit、scan、backup/restore、部署回滾演練 | T01–39 全部證據、無未解高風險、公開准入與法務核可 |

各階段小批次實作、測試、回報；不得一次生成整個產品。當依賴或環境阻塞時記錄 blocked，不跳過測試宣稱完成。資料庫 destructive 操作、production 發布、付費資源須事先確認。

Phase 1 前確認：PRD 暫定限制、管理員 IdP、10 分鐘影片與 300 秒觀看 Session 取捨、司法管轄／資料區域、審核人力、正式容量與預算。無法即刻決定的項目保留封閉測試及 fail-closed，不降低安全。

