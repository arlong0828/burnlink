# SecureLink

安全型匿名圖片與影片短網址分享平台。名稱可透過 `APP_NAME` 修改。

**目前狀態：可在本機匿名上傳與管理；尚無掃描、分享與觀看功能，未達 Production-ready。詳見 [實作狀態](docs/IMPLEMENTATION_STATUS.md)。**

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
| [ROADMAP](docs/ROADMAP.md) | Phase 0–6 任務與驗收 |
| [DECISIONS](docs/DECISIONS.md) | 決策、替代方案與限制 |

## 開發入口
需要 Rust、Node.js 24、Docker 與 PowerShell 7。

```powershell
pwsh scripts/dev-secrets.ps1                                   # 產生開發用機密（不進 git）
docker compose -f compose.dev.yaml up -d --build --wait
pwsh scripts/smoke-stack.ps1                                   # 驗證整組環境
pwsh scripts/check-foundation.ps1                              # fmt、Clippy、單元測試
pwsh scripts/test-integration.ps1                              # 真實 MySQL／Redis／S3 測試
pwsh scripts/check-supply-chain.ps1                            # 依賴與映像弱點、授權、SBOM
docker compose -f compose.dev.yaml down                        # 停止；加 -v 會刪除開發資料
```

網址為 http://localhost:8088（來源檢查只接受 localhost，不能改用 127.0.0.1），可用 `SECURELINK_HTTP_PORT` 更改。`.env.example` 是設定契約，不是可直接部署的設定。

尚未建立雲端資源或部署服務。
