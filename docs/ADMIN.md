# 管理後台設定

後台預設關閉。`ADMIN_ORIGIN` 為空時，所有 `/api/v1/admin/*` 都回 404。設定 `ADMIN_ORIGIN` 後，其餘設定缺一項 API 就不會啟動。

## 設定

| 變數 | 說明 |
|---|---|
| `ADMIN_ORIGIN` | 後台網址，例如 `https://admin.example.com`。必須和 `PUBLIC_BASE_URL` 不同；開發環境以外必須是 HTTPS。nginx 只接受 `admin.` 開頭的主機名稱。 |
| `ADMIN_OIDC_ISSUER` | 身分提供者的 issuer，必須和 ID token 的 `iss` 完全相同。 |
| `ADMIN_OIDC_CLIENT_ID`、`ADMIN_OIDC_CLIENT_SECRET(_FILE)` | 機密用戶端的憑證。 |
| `ADMIN_OIDC_MFA_CLAIM` | `amr` 或 `acr`，依身分提供者如何表示多因素驗證而定。 |
| `ADMIN_OIDC_MFA_VALUES` | 可接受的值，以逗號分隔。ID token 沒有其中任何一個值就拒絕登入。 |
| `ADMIN_SESSION_KEY(_FILE)` | 獨立的 256-bit 金鑰，格式同 `TOKEN_HASH_KEY`。 |
| `ADMIN_SESSION_SECONDS` | 登入有效時間，預設 900 秒，最長 3600 秒，不會自動延長。 |

在身分提供者登記的 redirect URI 是 `<ADMIN_ORIGIN>/api/v1/admin/auth/callback`。身分提供者必須支援 authorization code flow、PKCE（S256）、`max_age` 與 `auth_time`，並以 RS256、PS256 或 ES256 簽署。

正式環境應在反向代理前再以 VPN 或來源清單限制後台主機。

## 帳號

沒有內建帳號，也沒有新增帳號的 API。由資料庫管理者新增：

```sql
INSERT INTO admin_users (issuer, subject, role)
VALUES ('https://idp.example.com', '<ID token 的 sub>', 'reviewer');
```

角色為 `reviewer` 或 `administrator`。停用時設定 `disabled_at`，角色與停用都在下一個請求生效：

```sql
UPDATE admin_users SET disabled_at = UTC_TIMESTAMP(6) WHERE issuer = '…' AND subject = '…';
```

| 操作 | reviewer | administrator |
|---|---|---|
| 查看內容與檢舉、處理檢舉 | 可以 | 可以 |
| 檢視縮圖、核准或拒絕 | 可以，兒少安全檢舉除外 | 可以 |
| 下架、法律保全、安全事件 | 不可以 | 可以 |

## 處理規則

- 檢舉「未經同意的私密影像」與「兒少安全」時，內容會先停止公開並進入待審。經人工核准的內容不會因新的檢舉再次自動停止公開。
- 後台只顯示重新編碼後的縮圖，每次檢視都寫入稽核。未完成安全處理的檔案不能檢視，也不能核准。
- 下架與法律保全都會立即結束公開存取，而且不會復原。解除保全後檔案會繼續刪除。
- 檔案開始刪除後無法建立保全，API 回 `deletion_started`。

## 限制

- 只以測試程序內的 OIDC issuer 驗證過，尚未連接任何真實的身分提供者。啟用前必須實測登入、多因素驗證與停用帳號。
- 緊急檢舉只寫入安全事件與錯誤日誌（`urgent_report`），沒有郵件或即時通知。開放公開上傳前，必須有人監看並設定告警。
- 保全中的物件留在原本的私有 bucket，以資料庫狀態阻止刪除與存取，沒有移到獨立的儲存空間。
