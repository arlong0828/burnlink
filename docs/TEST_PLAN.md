# 測試與驗收計畫

Phase 0 僅文件檢查；以下全部為未執行的產品測試，不代表通過。使用真實 MySQL/Redis/S3-compatible 測試容器，另執行 R2 相容性測試；不得以 mocks 取代整合安全證據。

| ID | 案例與必須結果 |
|---|---|
| T01 | 匿名上傳端到端成功，無帳戶要求 |
| T02–06 | 非法格式、超限、偽 MIME、惡意檔、未掃描：拒絕且不可觀看 |
| T07–08 | 正確管理 token 僅操作所屬媒體；越權刪除拒絕 |
| T09–10 | 到期拒絕；錯密碼限流且 Argon2 併發有界 |
| T11–12 | 一次性；100 個獨立 cookie 同時 open，精確一個新 Session、view_count=1 |
| T13–16 | 3/5/10/15 秒各測；refresh、關頁、client clock 不改 deadline |
| T17–19 | bot GET 不消耗；burn 後拒絕；活動 stream 不再送 application chunk |
| T20–21 | suffix/open Range、206/416、合法重試不重算；跨 scope replay 拒絕 |
| T22–25 | SQL injection、XSS、path traversal、FFmpeg filter/shell injection 不執行 |
| T26–28 | 多維限流、Worker crash/retry/fencing、重複 cleanup 正確 |
| T29–31 | DB/storage 每步故障注入、API/Worker restart、共享媒體不誤刪 |
| T32–34 | CDN/proxy cache bypass；secret canary 不出 log；admin RBAC/MFA |
| T35 | 備份還原不復活 burned/revoked，Session 全撤銷 |
| T36 | metadata 移除、像素炸彈、浮水印輸出、decoder timeout |
| T37–39 | Turnstile replay、quota/kill switch；檢舉下架；資源與監控告警 |

Unit：狀態轉移、設定驗證、Range parser、Token scope、deadline。Integration/API：真 DB 交易、storage 封存競爭、限流故障。Playwright：Chromium/Firefox/WebKit、mobile viewport、鍵盤、上傳取消、cookie、背景遮蔽、影片 Range。Security：獨立審閱與受控測試資料，不存真實違法影像；malware 使用隔離測試標準樣本。

Load：固定主機規格、版本、資料量、網路位置；warmup 2 分鐘、持續 10 分鐘與 1 小時 soak，逐級 10/50/100 串流及 open 負載。記錄 RPS、p50/p95/p99、CPU、RSS、error rate、DB pool/等待、queue depth、active streams、撤銷延遲。壓測器與服務分主機；報告原始檔、命令與 commit，不捏造數據。容量目標待實測，burn 授權正確性不能因負載降低。

每階段失敗必須修正再測，未執行需標 blocked 與原因。正式驗收包含 35 項使用者要求及額外 T36–39，全數具證據；重大安全缺陷零未結案。

