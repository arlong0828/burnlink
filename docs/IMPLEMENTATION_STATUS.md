# 實作狀態

更新：2026-12-24。**Phase 1 至 5 的程式已實作，並在本機整合測試；Phase 6 只完成一部分。R2、正式 Turnstile 與真實身分提供者未驗證，法律審閱未完成，不得公開部署。**

## 已完成並驗證

| 項目 | 內容 | 證據 |
|---|---|---|
| 基礎設施 | 設定與機密、`/ready`、request ID、migration、任務佇列、Compose、最小權限、網路隔離 | 單元、整合測試、stack smoke |
| API 格式 | 固定的成功與錯誤格式；拒絕未知欄位、JSON 上限 16 KiB；OpenAPI 與程式不一致時測試失敗 | api 測試 |
| 匿名准入與上傳 | 匿名 Session、同源、CSRF、邀請碼、Turnstile、限流、配額、簽名直傳、封存、冪等重試 | 整合測試、Playwright |
| 媒體處理 | ClamAV 掃描、格式與尺寸檢查、沙箱解碼、重新編碼、去除中繼資料、浮水印、縮圖；掃描器失效時不放行；當機或失去 lease 不留殘檔 | 整合測試、Playwright |
| 分享與觀看 | 上傳完成直接取得分享連結、多連結、密碼、次數、期限、Range 串流；100 人搶一次性連結只有一人成功；預覽不消耗次數 | 整合測試、Playwright |
| 閱後即焚與撤銷 | 截止時間由資料庫決定，重新整理不延長；50 個同時串流在撤銷後 500ms 內全部由伺服器切斷（實測最慢 196ms） | 整合測試 |
| 檢舉與後台 | 匿名檢舉、緊急類別立即停止公開、OIDC 登入、角色、審核、下架、法律保全、稽核 | 整合測試（程序內 issuer）；畫面以固定回應在瀏覽器測試 |
| 個人模式 | 通過所有檢查的檔案直接公開，其餘照樣拒絕 | 整合測試、Playwright |
| 供應鏈 | cargo-deny、npm audit、自建映像掃描、CycloneDX SBOM | `check-supply-chain.ps1` |
| 備份還原（資料庫） | 加密備份；還原後刪除、下架、焚毀的內容不復活；拒絕遭竄改或過舊的資料 | `drill-restore.ps1` |

## 測試命令與結果（2026-12-24，Windows 11、Docker Desktop）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings` | 通過 |
| `cargo test --workspace --locked` | 通過，38 項 |
| `pwsh scripts/test-integration.ps1` | 通過，44 項 |
| `cd frontend; npm test; npm run build` | 通過，22 項 |
| `cd frontend; npm run test:e2e` | 通過，16 項；Chromium 桌面與手機尺寸，影片用 Chrome |
| `pwsh scripts/smoke-stack.ps1`、`check-supply-chain.ps1`、`drill-restore.ps1` | 通過 |

## 負載量測

`LOAD_TEST=1 npx playwright test load.spec --grep concurrent --project desktop`。單機、所有服務與 50 位模擬觀看者在同一台電腦，36.5 MB 影片，持續 20 秒，只代表這台機器：

| 指標 | 結果 |
|---|---|
| 總傳輸量 | 92.6 MB/s |
| 被誤中斷的串流 | 0 |
| 開啟連結 | p50 411 ms、p95 993 ms |
| 首個位元組 | p50 279 ms、p95 998 ms |
| 單一串流最長停頓 | 3.1 秒 |
| 停用後觀看端收完已在網路緩衝區的資料 | 最長 910 ms，每人約 3.4 MB |

最後一項不是伺服器持續傳送：伺服器端的切斷時間由整合測試驗證。已離開伺服器的資料無法收回。

## 尚未完成
- R2 相容性：簽名大小、If-None-Match、條件複製只在 SeaweedFS 測過。
- 正式 Turnstile 金鑰與真實身分提供者的登入。
- Firefox、WebKit。
- 自動內容政策檢查；上傳者自訂浮水印文字、中日韓浮水印字型。
- 緊急檢舉的即時通知。
- 備份排程、異地保存、還原後的物件清單比對，以及 RPO／RTO 實測。
- 較長時間與多機的負載測試；部署回滾演練。

## 已知限制
- 個人模式沒有人工審核，內容責任完全在上傳者。緊急檢舉會停止公開該內容；後台未開時無法恢復，只能重新上傳。
- 所有開啟功能的旗標預設 false。開發 Compose 為了使用與測試開啟上傳和個人模式，只綁 127.0.0.1 且需邀請碼。
- 串流上限在程序內計算，只支援單一 API 執行個體。
- 到期瞬間（最後約 0.3 秒）才要求串流時，連線可能直接關閉而沒有 410 回應；不會送出到期後的內容。
- 整合測試在本機高負載下曾偶發失敗兩次：「100 人同時開啟」與「50 條串流」各一次。兩次都是中途收到錯誤，不是多給了觀看權；原因未確定，之後加壓重跑未重現。
- Docker Desktop 上所有來源位址相同，開發環境的每 IP 限額實際上是全體共用。
- 開發環境的內部連線：MySQL 要求 TLS 但不驗證憑證，Redis 與 S3 為明文。正式環境須另行設計。
- 掃描結果只代表當天資料庫內容，第三方映像（MySQL、Redis、SeaweedFS、ClamAV）未掃描。
- 法律審閱、檢舉處理與保全能力未就緒，不得開放公開上傳。
