# 資料庫設計

MySQL 8.4 LTS／InnoDB；UTF8MB4，公開 code 採 ASCII binary collation。PK 使用內部 BIGINT UNSIGNED，不公開；對外 resource_id 用隨機 BINARY(16) unique。時間 DATETIME(6) UTC；所有表具 created_at，會變動的表具 updated_at。Token hash BINARY(32)，不保存原值。實際結構以 `migrations/` 為準；與下表的差異列於文末。

| 表 | 核心欄位與型別 | 索引／關聯 |
|---|---|---|
| media_files | id PK、resource_id、kind enum(image,video)、status enum(pending,processing,review,ready,rejected)、deletion_status enum(active,delete_pending,deleted)、size BIGINT、expires_at、deleted_at nullable、version BIGINT | unique(resource_id)、(deletion_status,expires_at,id) |
| media_variants | id、media_id FK、kind enum(processed,thumbnail)、object_key VARCHAR(255)、mime VARCHAR(64)、bytes BIGINT、width/height INT、duration_ms BIGINT nullable、checksum BINARY(32)、generation BIGINT | unique(object_key)、unique(media_id,kind,generation) |
| upload_sessions | id、resource_id、media_id FK、anonymous_session_id FK、status enum(created,uploaded,sealed,queued,failed,expired)、expected_bytes BIGINT、declared_mime、quarantine_key、snapshot_key nullable、etag nullable、expires_at、idempotency_hash、request_hash | unique(anonymous_session_id,idempotency_hash)、(status,expires_at,id) |
| share_links | id、resource_id、media_id FK、short_code CHAR(22)、status enum(ready,claimed,viewing,burned,expired,revoked)、password_hash VARCHAR(255) nullable、expires_at、first_viewed_at nullable、burn_at nullable、burn_after_seconds TINYINT nullable、max_views BIGINT nullable、view_count BIGINT、authorization_version BIGINT、download_assistance BOOL | unique(short_code)、(media_id,status,expires_at)、(status,burn_at,id)、(status,expires_at,id) |
| view_sessions | id、resource_id、link_id FK、anonymous_session_id FK、token_hash、key_version INT、authorization_version、expires_at、revoked_at nullable、idempotency_hash、request_hash、viewer_alias | unique(token_hash)、unique(link_id,anonymous_session_id,idempotency_hash)、(link_id,expires_at) |
| management_tokens | id、media_id FK、token_hash、key_version、scope enum(manage)、expires_at、revoked_at nullable | unique(token_hash)、(media_id,revoked_at) |
| media_jobs | id、media_id FK、kind enum(process,delete,reconcile)、status enum(queued,running,retry,done,dead)、dedupe_key VARCHAR(128)、attempts INT、available_at、lease_until nullable、fence BIGINT、owner VARCHAR(64) nullable、error_code nullable | unique(dedupe_key)、(status,available_at,id)、(status,lease_until,id) |
| reports | id、resource_id、link_id FK nullable、media_id FK nullable、category enum(illegal,nonconsensual,child_safety,malware,copyright,other)、description VARCHAR(2000)、status enum(new,triaged,actioned,dismissed)、assigned_admin_id FK nullable、resolved_at nullable | (status,created_at,id) |
| security_events | id、event_type VARCHAR(64)、request_id、subject_hash nullable、severity enum(info,warning,critical)、safe_details JSON | (created_at,id)、(event_type,created_at) |
| audit_logs | id、admin_id FK nullable、action、target_resource_id、request_id、reason VARCHAR(500)、safe_diff JSON | (created_at,id)、(target_resource_id,created_at) |
| admin_users | id、issuer、subject、role enum(reviewer,administrator)、disabled_at nullable | unique(issuer,subject) |
| anonymous_sessions | id、token_hash、expires_at | unique(token_hash)、(expires_at,id) |
| auth_sessions | id、token_hash、kind enum(management,admin,password_grant)、media_id FK nullable、link_id FK nullable、admin_id FK nullable、expires_at、revoked_at nullable、authorization_version | unique(token_hash)、(expires_at,id) |
| quota_reservations | id、upload_id FK、bytes BIGINT、status enum(reserved,committed,released)、day DATE、subject_hash | unique(upload_id)、(subject_hash,day) |
| deletion_tombstones | id、resource_id、deleted_at、reason、exported_at nullable | unique(resource_id)、(exported_at,id) |

CHECK：非負大小；burn 秒數白名單；burn 非 null 時 max_views=1；view_count 不超限；需要有效授權的 FK 不可為 null。跨表期限由交易檢查。FK 使用 RESTRICT，刪除由批次顯式排序，避免 cascade 誤刪稽核。報告必要證據採受控去識別快照，不能保存 Token。

上傳交易預約每日與全域配額，鎖順序固定；complete 原子狀態轉移與唯一 job。開啟交易見 BURN_AFTER_READ。Worker 領取使用 SELECT FOR UPDATE SKIP LOCKED，提交後執行 I/O，發布時比對 fence，舊 Worker 不得覆寫新結果。Storage I/O 不放長交易內。

報表採 keyset pagination，page limit≤100；避免逐筆查 variant 的 N+1。清理按索引分批 100 筆；EXPLAIN 與真實資料量測後驗收。migration 採 expand/contract、版本追蹤，破壞性變更需確認。媒體 binary 不進 DB。

有效期後立即拒絕讀取，soft delete 控制作業流程，實體物件刪除確認後 hard delete 非必要 metadata。DB 備份 7 天；稽核 90 天、一般事件 14 天為待核准政策。tombstone 必須獨立持久保存超過備份窗口，還原先套用 tombstone 並撤銷全部 Session。

## 與設計表的差異（Phase 1 migration）
- `media_files`：`deletion_status` 增加 `deleting`（不可逆刪除狀態）；增加 `moderation_status`、`policy_version`、`decision_reason`。`status = ready` 必須 `moderation_status = eligible`，由 CHECK 強制。
- `legal_holds`：依法律保全設計建立，另加 `resource_id`、`released_at`、`version`。
- `anonymous_sessions`、`auth_sessions`：增加 `key_version`，與其他 Token 表一致，供 key 輪替。
- `auth_sessions`：增加 `anonymous_session_id`；`password_grant` 必須綁匿名 Session。CHECK 強制每種 kind 只有自己的範圍欄位。
- `media_jobs`：領取索引改為 `(kind, status, available_at, id)`。Worker 依 kind 分開限併發；且每次只查單一 status，才能依索引順序只鎖一列，否則 SKIP LOCKED 會讓其他 Worker 誤以為沒有任務。查詢必須 `FORCE INDEX`：資料量小時 MySQL 會改走全表掃描加排序並鎖住所有任務，實測 40 次有 5 次漏領。
- `reports`：增加 `version`，供 If-Match。
- `deletion_tombstones` 不設 FK，必須能比媒體資料活得更久。
- 連線固定 UTC 與 READ COMMITTED，避免任務領取的 gap lock。

服務帳號權限見 `deploy/mysql/grants.sql`，每次 migration 後套用；新表未列入前服務無法存取。
