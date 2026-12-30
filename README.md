# SecureLink

安全型匿名圖片與影片短網址分享平台。名稱可透過 `APP_NAME` 修改。

**目前狀態：上傳、掃毒、轉檔、分享、觀看與閱後即焚可在本機使用；未達 Production-ready，不得開放公開上傳。詳見 [實作狀態](docs/IMPLEMENTATION_STATUS.md)。**

**Cloudflare 版：** [worker/](worker/README.md) 是不需要主機的個人版本，功能與安全範圍不同。

## 範圍
匿名上傳、私人管理憑證、多分享連結、密碼、期限、一次觀看、3/5/10/15 秒閱後即焚、嵌入式與動態浮水印、安全媒體閘道、檢舉及管理員審核。不含廣告、付款、訂閱或社群。

閱後即焚僅撤銷後續伺服器存取，不能遠端刪除觀看者已收到、錄影、截圖或另存的資料。未具備可靠內容審核及人工處理前只允許封閉測試。

## 規格索引

| 文件 | 內容 |
|---|---|
| [PRD](docs/PRD.md) | 產品需求、UX、限制、待確認事項 |
| [ARCHITECTURE](docs/ARCHITECTURE.md) | 模組邊界與八種 Mermaid 圖 |
| [DATABASE](docs/DATABASE.md) | 資料字典、索引、交易及生命週期 |
| [API_SPEC](docs/API_SPEC.md) | REST、授權、資料契約、錯誤與冪等 |
| [SECURITY](docs/SECURITY.md) | 安全控制與上線門檻 |
| [THREAT_MODEL](docs/THREAT_MODEL.md) | STRIDE、信任邊界及殘餘風險 |
| [MEDIA_PIPELINE](docs/MEDIA_PIPELINE.md) | 直傳、掃描、轉檔及一致性復原 |
| [BURN_AFTER_READ](docs/BURN_AFTER_READ.md) | 原子開啟、Session、串流撤銷 |
| [TEST_PLAN](docs/TEST_PLAN.md) | 需求追蹤、測試矩陣與效能計畫 |
| [DEPLOYMENT](docs/DEPLOYMENT.md) | 部署、備份、還原與回滾設計 |
| [ADMIN](docs/ADMIN.md) | 管理後台設定、角色與限制 |
| [ROADMAP](docs/ROADMAP.md) | Phase 0–6 任務與驗收 |
| [DECISIONS](docs/DECISIONS.md) | 決策、替代方案與限制 |

## 個人使用
開發環境已開啟個人模式（`PERSONAL_MODE`）：憑邀請碼上傳的檔案通過掃毒與重新編碼後即可分享，沒有人工審核。它只適合自己上傳、自己負責內容的情況，不能與公開上傳並存。

1. 依下節啟動環境，開啟 http://localhost:8088 。
2. 邀請碼在 `deploy/dev/secrets/upload_invite`。
3. 上傳時選擇觀看限制與密碼，完成後直接複製分享連結。狀態變成「可以分享」後對方才打得開。
4. 之後想停用連結、提早刪除或查看觀看次數，才需要管理憑證與「管理內容」頁。

開發環境只綁定本機，連結在別台裝置打不開。要給別人使用，必須先完成 [DEPLOYMENT](docs/DEPLOYMENT.md) 的正式環境設定。

## 開發入口
需要 Rust、Node.js 24、Docker 與 PowerShell 7。

```powershell
pwsh scripts/dev-secrets.ps1                                   # 產生開發用機密（不進 git）
docker compose -f compose.dev.yaml up -d --build --wait
pwsh scripts/smoke-stack.ps1                                   # 驗證整組環境
cargo clippy --workspace --all-targets --locked -- -D warnings; cargo test --workspace --locked
pwsh scripts/test-integration.ps1                              # 真實 MySQL／Redis／S3／ClamAV／FFmpeg 測試
cd frontend; npm ci; npm test; npm run test:e2e; cd ..         # 前端與瀏覽器測試（需要 Chrome 與執行中的環境）
pwsh scripts/drill-restore.ps1                                 # 備份還原演練
pwsh scripts/check-supply-chain.ps1                            # 依賴與映像弱點、授權、SBOM
docker compose -f compose.dev.yaml down                        # 停止；加 -v 會刪除開發資料
```

網址為 http://localhost:8088（來源檢查只接受 localhost，不能改用 127.0.0.1），可用 `SECURELINK_HTTP_PORT` 更改。`.env.example` 是設定契約，不是可直接部署的設定。

尚未建立雲端資源或部署服務。
