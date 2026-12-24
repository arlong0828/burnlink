# 部署與營運設計

開發 profile 為 `compose.dev.yaml`（frontend、api、worker、mysql、redis、clamav、nginx、S3-compatible storage）；尚無 production profile。production 使用 R2；不建立付費資源或未確認部署。

Rust multi-stage build，runtime 無 compiler；non-root、read-only rootfs、cap_drop、no-new-privileges、CPU/memory/pids/temp limits、healthcheck、restart policy。只 Nginx 對外，DB/Redis/ClamAV 無 host port；網路區分 edge/app/data/worker，解碼子程序無外網。secret mounts 逐服務最小權限；映像固定 digest。

Nginx stream 路徑 proxy_buffering off、proxy_cache off、gzip off、固定 timeout、可信 proxy、限制 body；Cloudflare 對 API/share/stream bypass cache，實測 Age/CF-Cache-Status 與回源。TLS origin 驗證，防繞 WAF。

發布順序：稽核→備份 metadata→單次 migration job→API/Worker readiness→smoke→切換流量。migration 由 `securelink-migrate` 執行，之後套用 `deploy/mysql/grants.sql`；production 流程尚未演練。expand/contract 支援前後版本；回滾先停止新上傳、停止領任務、回舊映像，不能盲目 down migration。不可逆資料變更先確認。

備份：每日加密 DB metadata backup、7 天保存、不同最小權限位置；不備份媒體、不開 object versioning。持續匯出 deletion tombstones 至獨立 ledger，保留超過最舊可還原備份；匯出落後告警。RPO/RTO 暫定 24h/4h，須演練驗證。

還原：隔離網路→還原 DB→套用所有 tombstone→以 UTC 重算期限→撤銷全部 Session/舊邀請→與物件清單 reconciliation→過期或 missing object 禁止存取→驗證 burned 不復活→核准後接流量。不確定 ledger 完整性時維持停止服務。

工具：`deploy/backup/backup.sh`（`backup`／`ledger`，帳號只需 SELECT）與 `restore.sh`。`ledger` 須頻繁匯出，還原只接受比備份新的帳本；帳本裡有無法對應的法律保全時，還原以失敗結束並保留 `restore_holds` 供人工處理。`pwsh scripts/drill-restore.ps1` 以拋棄式資料庫演練。排程、異地保存、匯出落後告警與物件清單比對尚未實作。

監控：request rate/latency/error、pool、RSS、queue age/depth、scan signature age、cleanup lag、storage quota、burn stream cutoff、拒絕數。metrics 不含 token/code/IP 或高基數 resource labels。/health 與 /ready 只回簡短狀態；metrics 內網。告警需具名值班人。

