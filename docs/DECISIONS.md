# 架構決策紀錄

狀態均為 Phase 0 提案，待使用者確認；安全底線不得於實作時默默放寬。

| ADR | 決策與理由 | 替代方案／代價與限制 |
|---|---|---|
| 001 | Modular Monolith + 獨立 Worker；Cargo Workspace 六 crates | 微服務增加一致性與營運成本；單一程序轉檔易拖垮 API |
| 002 | MySQL 8.4 LTS（MySQL 8 系列）InnoDB 為 source of truth | Redis-only 鎖／queue 無法單獨保障持久權限；8.0 非新專案首選 |
| 003 | 所有 V1 媒體經 gateway，無公開下載簽名網址 | 一般媒體 signed URL 較便宜，但撤銷延遲不一致；較高源站流量成本 |
| 004 | 16-byte 分享碼、32-byte 管理／Session Token，base64url 無 padding | Sequential ID 洩漏枚舉；share code 是知悉型能力，仍可能被轉傳 |
| 005 | 高熵 Token 使用 HMAC-SHA-256（用途分域、版本化 key），密碼 Argon2id | Token 不需昂貴 Argon2；管理憑證只存 hash、原值僅發放一次 |
| 006 | management token 換 HttpOnly scoped Session；不放任何前端持久儲存 | 全部 bearer 放 JS 易被 XSS 竊取；CSRF 控制不可省略；遺失不能恢復 |
| 007 | POST open 交易內 READY→CLAIMED→VIEWING、建立 Session | 不提交可長期占用的 CLAIMED；open 即開始倒數，慢網路無補時 |
| 008 | 即焚強制單 Session；普通多次連結首看後維持 VIEWING，可再次原子計數 | 多人同享首次倒數語意混淆；單次的有效 Session 可合法重試 |
| 009 | 連結即焚不直接刪共用媒體；最後有效引用與有效 Session 結束才清理 | 每連結複製媒體浪費空間；整媒體即焚 V1 不提供 |
| 010 | SQL 持久任務 + lease、fencing、SKIP LOCKED；Redis 只加速喚醒 | 需要掃描索引與失敗復原；不使用不可復原 Redis queue |
| 011 | 直傳物件不可直接作掃描結果來源；固定 immutable snapshot 再掃描與發布 | presign 在到期前可能覆寫；需條件 copy／串流快照與 provider 測試 |
| 012 | 直接 PUT presign 300 秒，complete 驗證實際大小；全域預約且 quarantine 限額告警 | 不能假定 browser 可安全設定 Content-Length 或 presign 自帶 size cap；公開前需證明限額策略，否則改受控上傳閘道並再審閱 |
| 013 | 依使用者後續指示改採 risk-based-notice-action，安全／政策檢查失敗不公開；一般內容不逐件人工預審 | 正式免邀請匿名上傳須具備通知處理與依法保全能力 |
| 014 | MySQL UTC 為權威；活動串流每 250ms 有界 DB 檢查，加本機保守 deadline | 不能回收網路已送出 bytes；增加 DB 負擔，需量測；Redis 通知只加速 |
| 015 | 媒體不備份、不保留版本；DB 加密備份 7 天，獨立 tombstone ledger | 無法還原誤刪媒體；恢復舊 DB 不能讓已燒毀內容復活 |
| 016 | 管理員使用獨立 admin origin、OIDC+MFA、最小 RBAC | 依賴 IdP；不自行建簡化密碼登入冒充安全後台；供應方待確認 |
| 017 | V1 私有 bucket 分 quarantine/private，各前綴分權限，production R2 | Prefix 不等於 IAM boundary；實際 R2 權限以 bucket 隔離並測試 |
| 018 | closed-test 採短效邀請 capability，不需一般帳戶 | 邀請可分享，仍需限流與審核；正式准入模式須再次審閱 |
| 019 | unknown／unavailable 分享公開介面統一 404；已授權 Session 可得 410 | 較難辨識失效原因，但減少存在性 oracle；管理介面保留詳情 |
| 020 | 已開始的 burn、已消耗單次、終結連結不可重設；更新保護撤銷既有 Session | 管理操作可能中止觀看；需要 ETag/If-Match 防覆寫 |
| 021 | 開發用 S3-compatible storage 採 SeaweedFS，映像固定 digest；只有需驗證的 S3 port 離開 loopback | MinIO 社群版已停止提供映像更新。SeaweedFS 行為不等於 R2，相容性仍須對 R2 實測 |
| 022 | migration、API、Worker 使用不同 DB 帳號，逐表授權並於 migration 後套用 | 新增資料表需同步更新 grants.sql；漏改時服務拒絕存取而非過度授權 |
| 023 | 依賴失效時 API 仍啟動，`/ready` 回 503，`/health` 維持 200 | 啟動即失敗會造成重啟迴圈；設定缺漏或格式錯誤仍拒絕啟動。`/ready` 不經公開 proxy |
| 024 | 公開 proxy 不記錄 URI，nginx error log 只留 crit | 分享碼在路徑中；代價是 proxy 端除錯資訊較少，改以 X-Request-ID 對照 API log |
| 025 | 直傳網址簽入 Content-Length、Content-Type 與 If-None-Match: *，封存用條件複製 | 大小、型別與不可覆寫由儲存端強制；已在 SeaweedFS 實測，R2 尚未驗證，未通過前不得用於 R2 |
| 026 | 配額以單列 `quota_gate` 鎖序列化 | 併發預留不會超限；init 寫入因此逐筆進行，封閉測試規模可接受 |
| 027 | 多列媒體變更一律先鎖 media_files 再動子表 | 單一鎖順序，避免刪除、完成與取消互相死鎖 |
| 028 | 實體刪除等到上傳網址失效後才執行 | 避免刪除後重傳留下孤兒物件；存取權在請求當下就已撤銷 |
| 029 | 封閉測試以邀請碼限制上傳；`PUBLIC_UPLOAD_ENABLED=true` 時 API 拒絕啟動 | 內容審核與檢舉能力就緒前不可能誤開公開上傳 |
| 030 | 自建映像在建置時套用套件更新，nginx 取自官方來源 | 上游映像重建較慢；代價是建置不完全可重現，以掃描與 SBOM 補強 |
| 031 | 刪除帳本在撤銷的同一筆交易寫入，不等實體刪除 | 還原時不會漏掉剛下架、尚未清除的內容 |
| 032 | 還原後撤銷全部分享連結 | 備份之後的焚毀、觀看與撤銷無法從備份得知；上傳者以管理憑證重建連結 |
| 033 | 備份以 OpenSSL CMS（AES-256-GCM）加密給憑證 | 備份主機只有公鑰，不能讀回備份；私鑰須離線保管，遺失即無法還原 |
| 034 | 每個檔案預設需人工核准；`PERSONAL_MODE=true` 時，憑邀請碼上傳的檔案通過掃毒與重新編碼後直接公開。Worker 拒絕它與 `PUBLIC_UPLOAD_ENABLED` 並存 | 上傳者就是營運者時，人工審核沒有意義；記為 `personal-1`，可與人工決定區分，緊急檢舉仍會停止公開 |
| 035 | 解碼器在 Landlock 沙箱的子程序執行，需要 Linux 6.2 以上 | 不受信任的檔案不能碰到機密、網路或其他工作目錄 |
| 036 | 活動串流由單一檢查器批次確認，使用專屬資料庫連線 | 每個串流各自查詢時，50 人同時觀看會互相排擠連線並被誤切斷 |
| 037 | 串流上限在 API 程序內計算，只支援單一 API 執行個體 | 目前規模不需要跨程序協調；擴充前必須改為共用計數 |
| 038 | 最後一個連結焚毀或到期後刪除媒體；上傳者自行停用連結則保留 | 用完即刪，同時允許停用後重新分享 |
| 039 | 所有文字檔一律 LF（`.gitattributes`） | 設定檔會掛載到 Linux 容器，migration 以內容計算 checksum |

## 套件與版本決策
採使用者指定生態；精確 patch 與映像 digest 在 Phase 1 解析、編譯、稽核後鎖定，不宣稱目前已證明無漏洞。候選線以官方實際可用穩定版為準；不得照舊文章盲目固定過期 patch。

| 組件 | 選擇理由／相容性 gate |
|---|---|
| Rust stable、Axum、Tokio、Tower／Tower HTTP | async／backpressure、生態互通；同一 http/body 主版本，最少 features |
| SQLx/MySQL、Serde、thiserror、anyhow | 參數化與 query 檢查；domain error 與外部回應分離 |
| tracing/subscriber、utoipa | 結構化且欄位 allowlist；Phase 1 產 OpenAPI 與契約差異測試 |
| Argon2id、OS RNG、成熟 HMAC／constant-time crate | 標準 primitive 與 key 分域，不自製密碼學 |
| S3 SDK、Redis client | 實測 R2 presign、條件複製、Range、刪除與 TLS；限制 SDK retry 與 buffer |
| image/imageproc、FFmpeg/FFprobe、ClamAV | 解碼重編碼與嵌入浮水印、影片串流暫存、獨立惡意檔案掃描；限制 codec surface |
| Vue 3、TypeScript、Vite、Tailwind、Pinia、Router、Axios | 使用者指定，成熟 UI/tooling；Node engine 與 plugin peer dependency 全部符合 |
| Vitest、Playwright | component／unit 與跨瀏覽器真實 cookie、影片、Range 行為 |
| MySQL 8.4 LTS、Redis、Nginx、Docker Compose | 避免 Kubernetes；Redis license 與映像維護狀態列入稽核 |

Phase 0 已查閱 Axum、SQLx 官方文件及 Vite engine 指引，尚未安裝依賴或建立 lockfile；相容性與漏洞結論留待真實解析結果。版本清單、MSRV、OS packages、SBOM、license 與 audit 日期必須在 Phase 1 記錄，不能只寫 latest。
