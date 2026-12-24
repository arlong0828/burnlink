# REST API 規格

Prefix `/api/v1`；JSON UTF-8。成功 `{data:...,request_id:...}`，失敗 `{error:{code,message},request_id:...}`；stream 為 binary、204 無 body 是明確例外。RFC3339 UTC 時間；resource ID 為不可預測字串。JSON 上限 16KiB，拒絕未知欄位與不合法 enum。所有回應帶 X-Request-ID，外來 ID 僅接受受限格式或重新產生。

匿名／管理／觀看／admin cookie 分用途、Secure、HttpOnly、SameSite=Strict、host-only；變更操作驗證 Origin、CSRF 與 Fetch Metadata。管理憑證只允許 Authorization header 交換，不進 query。公開 code 不是管理權。admin 獨立 origin、OIDC+MFA，RBAC 每次驗證。

| 方法與路徑 | 授權與輸入 | 成功 |
|---|---|---|
| POST /uploads/init | 匿名准入、Turnstile；filename僅副檔名驗證、mime、bytes、link_settings、watermark；Idempotency-Key | 201 upload_id、media_id、PUT URL、headers、expires_at、management credential（僅一次） |
| POST /uploads/complete | 原上傳匿名 Session 或媒體管理；upload_id | 202 processing status |
| GET /uploads/{id}/status | 同上 | 200 stage、safe failure code |
| DELETE /uploads/{id} | 同上、CSRF | 202 cancel and cleanup |
| POST /management/session | 管理 bearer、限流 | 200，設定管理 cookie |
| DELETE /management/session | 管理 Session | 204 logout |
| GET /media/{id} | 所屬管理 Session | 200 metadata、links、view counts |
| DELETE /media/{id} | 所屬管理、If-Match | 202 revoke all and delete pending |
| POST /media/{id}/links | 所屬管理、settings、Idempotency-Key | 201 link_id、share_url |
| PATCH /links/{id} | 所屬管理、If-Match、settings | 200 new version；撤銷既有觀看 Session |
| DELETE /links/{id} | 所屬管理 | 204 revoke，重複仍成功 |
| GET /share/{code} | 公開、限流 | 200 generic prompt；不計次、不回媒體 URL |
| POST /share/{code}/verify | 匿名 cookie、password、CSRF、限流 | 200，短效 password grant cookie |
| POST /share/{code}/open | 匿名 cookie、必要 grant、CSRF、Idempotency-Key | 201 session alias、server_now、expires_at、burn_at；HttpOnly view cookie |
| GET /share/{code}/session | 綁定匿名／觀看 Session | 200 fixed deadline、state；不延長 |
| GET /share/{code}/stream | view cookie、link scope、DB 狀態 | 200/206 binary |
| POST /share/{code}/report | 匿名 Session、CSRF、限流、category、description | 202 generic receipt |
| POST /admin/auth/login | 同源、OIDC state/nonce/PKCE 流程入口 | 200 authorization redirect URL |
| GET /admin/auth/callback | 驗證 IdP callback、state、nonce、code | 303 admin home、cookie；此為必要補充 endpoint |
| POST /admin/auth/logout | admin、CSRF | 204 revoke session |
| GET /admin/media | reviewer/admin、cursor、limit | 200 metadata page |
| GET /admin/reports | reviewer/admin、filters | 200 page |
| PATCH /admin/reports/{id} | reviewer/admin、status、reason、If-Match | 200 audited resolution |
| POST /admin/media/{id}/takedown | admin、reason、CSRF | 202 revoke and audit |
| POST /admin/media/{id}/review | reviewer、approve/reject、reason | 200 audited decision |
| GET /admin/security-events | admin、cursor | 200 redacted page |

settings：password 可省略或 null（移除）；8–128 字元且 UTF-8≤512 bytes、不 trim；expires_at≤media expiry；max_views 正整數或 null；burn_after_seconds null/3/5/10/15；download_assistance boolean。watermark：text≤100 字元／400 bytes、opacity 0.1–1、font_size 12–96、position center/top_left/top_right/bottom_left/bottom_right/tile；不得接受 font path 或 filter string。

錯誤：400 malformed、401 missing authentication、403 forbidden、404 unavailable、409 conflict/idempotency mismatch、410 已授權 Session 終結、412 stale version、413 too large、415 unsupported media、422 semantic validation、429 rate limited（Retry-After）、503 dependency unavailable。公開不存在／撤銷／未審核統一 unavailable，管理者可得詳細狀態。

冪等鍵 16–128 ASCII 字元，綁 principal、route、body hash，保存至少 24 小時；不得存含明文 secret 的回應。init 回應遺失且憑證未收到時，可由原匿名 Session 在未發放確認前旋轉管理 token；旋轉立即撤銷先前 token 並記錄，不重建媒體／重扣額度。Phase 2 必須針對此流程做斷線測試。

Range 僅單一 bytes 區間，支援 suffix、open-ended；合法但超出長度回 416 與 Content-Range bytes */length。206 回正確 Content-Length、Content-Range、Accept-Ranges；不以 ETag／304 繞過授權。所有受保護回應 private,no-store、no-referrer、nosniff。停止中途 stream 只能截斷連線，不能再改 HTTP status。

GET /health 僅 liveness，GET /ready 依關鍵依賴回 200/503、不揭露名稱；metrics 只內網。Phase 1 用 utoipa 建 OpenAPI，後續每 endpoint 實作時加入 schema、examples 與契約測試；本文件不是已產出的 OpenAPI artifact。
