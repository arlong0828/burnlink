# Cloudflare 版

以 Cloudflare Worker 執行的個人版本，不需要自己的主機。前端與 `/api/v1` 沿用原專案，後端重新撰寫。

| 元件 | 用途 |
|---|---|
| Worker（`src/index.ts`） | 提供前端、轉送 API、把上傳內容直接寫入 R2 |
| Durable Object（`src/vault.ts`） | 單一執行個體，以內建 SQLite 保存所有狀態；負責授權、限流、串流、到期清理 |
| R2 | 私有儲存空間，沒有公開網址 |

## 與原版的差異

- **沒有掃毒**：Worker 無法執行 ClamAV。
- **沒有重新編碼**：只檢查檔案結構並移除中繼資料。惡意構造的檔案仍可能攻擊觀看者的解碼器，因此只適合自己上傳的內容，上傳一律需要邀請碼。
- **沒有燒進檔案的浮水印**：只有觀看頁面上的動態浮水印。
- 影片不轉檔，觀看者的瀏覽器必須支援原本的編碼。iPhone 的 HEVC 影片在部分瀏覽器無法播放。
- 影片上限 95 MB，因為 Cloudflare Free 與 Pro 方案拒絕超過 100 MB 的請求。
- 沒有管理後台。檢舉存在 `reports` 資料表，並寫入 Worker log。

中繼資料的處理範圍：

- JPEG、PNG、WebP：移除 EXIF、GPS、XMP、註解與檔尾附加資料。JPEG 保留方向；PNG 與 WebP 若靠 EXIF 記錄方向，顯示時可能會轉向。
- MP4、MOV：移除標題、位置等資訊與中繼資料軌的索引。軌道本身的取樣資料（例如逐秒位置）仍留在檔案內，一般播放器讀不到，但鑑識工具可能找得到。建立時間也會保留。
- WebM：不移除中繼資料。

## 閱後即焚的計時

圖片完整顯示或影片開始播放後才開始倒數，下載時間不計入。開啟後 60 秒內沒有顯示內容，連結也會失效。倒數由觀看頁面回報開始，因此刻意修改頁面的人最多可以拖延到 60 秒。

## 觀看紀錄

上傳者可以看到每次觀看的時間、裝置類型，以及 Cloudflare 依 IP 推估的國家與城市。IP 本身不保存。紀錄在內容結束約一天後刪除，上傳者手動刪除內容時立即刪除。使用須知已說明這項蒐集，修改時請保持一致。

管理憑證與縮圖存在上傳者瀏覽器的 localStorage（最近 20 筆），內容焚毀後縮圖仍會保留到紀錄過期或被清除。能使用該瀏覽器的人都能管理這些內容。

## 本機執行

需要 Node.js 22.19 以上。

```sh
npm --prefix ../frontend ci
npm ci
cp .dev.vars.example .dev.vars   # 填入 UPLOAD_INVITE 與 TOKEN_KEY
npm run dev                      # http://localhost:8787，只能用 localhost
```

檢查：`npm run typecheck`、`npm test`。瀏覽器測試在 `../frontend` 以 `E2E_BASE_URL=http://localhost:8787 npx playwright test upload view` 執行，`.dev.vars` 的邀請碼須與 `deploy/dev/secrets/upload_invite` 相同，並調高限流數值。

## 部署

1. 登入並建立儲存空間。R2 須先在 Cloudflare 後台啟用。

   ```sh
   npx wrangler login
   npx wrangler r2 bucket create burnlink-media
   ```
2. 在 Cloudflare 後台建立 Turnstile widget，hostname 填正式網域，把 site key 填入 `wrangler.jsonc` 的 `TURNSTILE_SITE_KEY`。
3. 使用自己的網域時，在 `wrangler.jsonc` 加入：

   ```jsonc
   "workers_dev": false,
   "routes": [{ "pattern": "burn.example.com", "custom_domain": true }]
   ```
   分享連結一律使用 `SHARE_SUBDOMAIN` 設定的子網域（預設 `b`，例如 `b.example.com`）。這個子網域也要加到 Worker 與 Turnstile；不需要時設為空字串。
4. 部署並設定機密。設定完成前無法上傳。

   ```sh
   npm run deploy
   npx wrangler secret put UPLOAD_INVITE
   npx wrangler secret put TOKEN_KEY          # 至少 32 個隨機字元
   npx wrangler secret put TURNSTILE_SECRET
   ```

更換 `TOKEN_KEY` 會讓所有 Session 失效，已上傳的內容也無法再管理。測試用的 Turnstile 金鑰在 localhost 以外會被拒絕。

## 處理檢舉

私密影像與兒少安全類的檢舉會立即停止公開該內容。確認沒有問題後，在 Cloudflare 後台以 Durable Object 的 Data Studio 執行：

```sql
UPDATE media SET status = 'ready', approved = 1 WHERE id = '…' AND status = 'review';
```
