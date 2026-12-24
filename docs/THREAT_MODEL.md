# STRIDE 威脅模型

資產：媒體、觀看與管理能力、密碼 hash、管理員 Session、儲存費用、審核紀錄、可用性。攻擊者包括匿名上傳者、知悉分享碼的觀看者、被入侵瀏覽器、網路攻擊者及內部濫權者。信任邊界見 ARCHITECTURE。

| 類別 | 威脅／影響 | 控制 | 驗證／殘餘風險 |
|---|---|---|---|
| Spoofing | 偽造 IP、管理 Token、admin 身分 | 可信 proxy、CSPRNG、scope、OIDC MFA | T07/34；被盜 cookie 在期限內仍可濫用 |
| Tampering | 物件掃描後覆寫、修改倒數、SQL/filter injection | immutable snapshot、DB 時間、參數化、固定 filter grammar | T16/22/25/29；provider 條件複製須實測 |
| Repudiation | 管理員否認下架、匿名行為不可追責 | append-only audit、request ID、最小事件記錄 | T33/38；匿名不保證可追溯自然人 |
| Information disclosure | Referer、log、cache、IDOR 洩漏 | no-store、redaction、授權、私有 bucket | T08/32/33；合法觀看者可保存 |
| Denial of service | Argon2、解壓炸彈、慢讀、queue 與儲存耗盡 | 有界資源、限流、像素限制、quota、timeouts | T03/26/39；分散式濫用仍需 WAF/營運 |
| Elevation of privilege | decoder RCE、Reviewer 越權、Worker 偷 cloud secret | sandbox、RBAC、最小憑證與 egress | T24/34/36；第三方 zero-day 無法排除 |

優先阻擋：未審核公開、首看競爭、Token 洩漏、還原復活、掃描與發布 TOCTOU。首輪公開上線前需獨立安全審閱。每項風險須有負責角色（backend/security/operations/moderation），例外記入 DECISIONS，不以接受風險取代必需控制。

