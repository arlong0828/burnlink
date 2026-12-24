# 系統架構

採 Modular Monolith 與獨立 Worker。domain 不依賴 HTTP／SQL；application 定義 use case 與必要 repository port；infrastructure 實作 SQLx、Redis、R2、Turnstile；api 負責 DTO、router、handler、middleware；common 僅放設定與錯誤共用型別；media-worker 編排持久任務。CPU 密集處理隔離於受限程序。

## 系統圖
```mermaid
flowchart LR
 B[Vue Browser] --> C[Cloudflare WAF]
 C --> N[Nginx]
 N --> A[Axum API and Gateway]
 A --> D[(MySQL)]
 A --> R[(Redis)]
 A --> S[(Private R2)]
 B --> Q[(Quarantine R2)]
 W[Media Worker] --> D
 W --> Q
 W --> S
 W --> V[ClamAV and FFmpeg]
```
## 上傳時序
```mermaid
sequenceDiagram
 Browser->>API: init + Turnstile + idempotency
 API->>MySQL: reserve quota and upload session
 API-->>Browser: short PUT URL and management credential
 Browser->>R2: PUT quarantine
 Browser->>API: complete
 API->>R2: HEAD and immutable snapshot
 API->>MySQL: enqueue durable job
```
## 處理時序
```mermaid
sequenceDiagram
 Worker->>MySQL: claim job with lease and fencing
 Worker->>R2: stream snapshot into bounded temp disk
 Worker->>ClamAV: scan
 Worker->>Processor: validate and reencode watermark
 Worker->>Moderator: request content review
 Moderator-->>Worker: approved or rejected
 Worker->>R2: private processed object
 Worker->>MySQL: publish variant with current fence
```
## 即焚時序
```mermaid
sequenceDiagram
 Viewer->>API: GET prompt
 Viewer->>API: POST open
 API->>MySQL: transaction claim and create session
 MySQL-->>API: fixed deadline
 Viewer->>Gateway: stream with cookie
 Gateway->>MySQL: authorize
 Gateway->>R2: private range read
 Gateway-->>Viewer: bounded chunks until deadline
```
## 狀態圖
```mermaid
stateDiagram-v2
 [*] --> READY
 READY --> CLAIMED
 CLAIMED --> VIEWING
 VIEWING --> BURNED
 READY --> EXPIRED
 VIEWING --> EXPIRED
 READY --> REVOKED
 VIEWING --> REVOKED
```
CLAIMED 僅存在於未提交交易；普通多次連結 VIEWING 可再次授權。媒體清除狀態獨立 ACTIVE→DELETE_PENDING→DELETED。

## ER 圖
```mermaid
erDiagram
 media_files ||--o{ media_variants : contains
 media_files ||--o{ share_links : shares
 media_files ||--o{ management_tokens : manages
 media_files ||--o{ upload_sessions : receives
 media_files ||--o{ media_jobs : processes
 share_links ||--o{ view_sessions : grants
 share_links ||--o{ reports : receives
 admin_users ||--o{ audit_logs : acts
 admin_users ||--o{ reports : reviews
```
## 部署圖
```mermaid
flowchart TB
 Internet --> Cloudflare --> Nginx
 subgraph Host
 Nginx --> Frontend
 Nginx --> API
 API --> MySQL
 API --> Redis
 Worker --> MySQL
 Worker --> ClamAV
 end
 API --> R2
 Worker --> R2
```
## 信任邊界
```mermaid
flowchart LR
 subgraph Untrusted
 Browser
 Upload[Uploaded bytes]
 end
 subgraph Edge
 WAF
 Proxy
 end
 subgraph Application
 API
 DB
 end
 subgraph Sandbox
 Decoder
 Scanner
 end
 Browser --> WAF --> Proxy --> API --> DB
 Upload --> Scanner --> Decoder
```
API、Worker、掃描器與資料庫使用獨立服務權限。所有外部結果皆驗證。Redis 故障使限流相關寫入 fail closed；DB 故障拒絕媒體授權。readiness 不暴露依賴資訊。關機先停止接新請求，有限時間 drain，Worker 停止領取並讓 lease 可恢復。
