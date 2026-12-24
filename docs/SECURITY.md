# 安全規格

所有功能尚未實作；本文件為強制驗收控制。

HTTPS only、HSTS（確認子網域後才 includeSubDomains）、CSP default-src 'self'、object-src 'none'、base-uri 'none'、frame-ancestors 'none'；Turnstile script/frame 只開官方必要 origin；禁止 unsafe-eval。Referrer-Policy no-referrer、nosniff、Permissions-Policy 關閉 camera/microphone/geolocation。CORS 明確 allowlist；credentials 不可搭配星號。

Origin 僅接受可信 Cloudflare／反向代理流量；應驗證來源網段及 authenticated origin 機制，再解析 forwarding headers；其他來源不可自行提供 IP。Nginx、Cloudflare、APM 都不得記錄完整分享路徑、cookie、body、query 或 presigned URL。路由模板與 request ID 可記錄。

管理 Token／Session 由 OS CSPRNG 產生 32 bytes，share code 16 bytes。Token HMAC 分域、key version 與 constant-time 比較；只存 hash。管理憑證遺失不恢復；支援撤銷與旋轉。password 使用 Argon2id，初始 64MiB、3 iterations、parallelism 1，同時最多 2 件；spawn_blocking 前取得 semaphore，排隊亦有上限。參數須在部署主機量測。

所有寫入使用參數化 SQL；每筆資源驗證 ownership/scope。前端不使用 v-html 呈現外部文字；輸出 escaping。Cookie 授權必須 CSRF、Origin、Fetch Metadata；password grant 綁 link version。Session 被盜後仍可能重放至撤銷／到期，不能宣稱完全避免；不以 IP 綁定作唯一授權。

限流採 IP pseudonym、匿名 Session、link、全域多維度；Redis Lua 原子計數，DB 持久每日額度。Redis 不可用時拒絕上傳、驗密碼與憑證交換；不默認放行。Turnstile 後端 Siteverify 檢查 hostname/action，另以 challenge hash 防本地併發重用。kill switch 只關新上傳，不影響下架。

Worker non-root、read-only rootfs、cap_drop ALL、no-new-privileges、CPU/memory/pids/tmp disk 限制、程序 deadline、process group kill。FFmpeg env 清空不需 secret；只允許本地檔案 protocol，拒絕外部 URL／playlist，隔離網路。R2 存取由編排程序執行；解碼子程序不得持有 cloud credentials。

CI：cargo fmt/clippy/test/audit/deny、npm audit、secret scan、容器 scan、SBOM。重大／高風險未解決不得發布；例外必須可追蹤風險核准與期限。精確版本與漏洞狀態須在鎖檔產生後查證，本階段不宣稱安全稽核通過。

