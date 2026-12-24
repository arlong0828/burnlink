# 媒體處理規格

init 先驗證准入、Turnstile、限流及每日／全域配額，交易建立 upload reservation 與 pending media。由系統產生 object key，禁止使用檔名當路徑。PUT presign 300 秒、Session 900 秒；僅指向 private quarantine bucket，簽名 Content-Type 不是內容可信證明。

complete 驗證 HEAD 實際大小與申報、etag／checksum，封存唯一 snapshot：優先 provider 支援且已測試的 conditional copy；不支援時串流下載至有界暫存、確認限制及完整 checksum 後以新唯一 key 上傳。後續只處理 snapshot，不再讀取可重複 PUT 的原 key。發布不可依賴使用者提供的 ETag 當內容 hash。原上傳 key 在 presign 到期後再次清理，避免刪除後重放留下孤兒。

Worker 依序掃描 ClamAV → magic/container/codec 驗證 → FFprobe 有界輸出與 timeout → 安全解碼 → metadata 移除 → 浮水印嵌入 → 重編碼 → 檢查輸出限制 → 內容審核 → 私有 processed/thumbnails → 原子發布 ready。任何階段失敗不公開。ClamAV unavailable／signature 過舊不得視為通過。ClamAV 不辨識違法影像。

圖片限定 JPG/PNG/WebP，拒絕動畫及超像素尺寸；以 image allocation limits 與程序記憶體限制雙重控制。圖片依方向正規化後刪 EXIF/GPS/XMP。影片使用本地暫存串流，不整檔進 RAM；限制長度、解析度、fps、track、probe bytes、stderr 大小。保留選定既有音軌，無音軌不補音樂。

浮水印以受控字體與文字檔，FFmpeg expansion=none，filter 數值與位置由 enum 產生；Command.args 不經 shell，也不可將使用者字串插入 filter。imageproc 同樣限制文字長度與繪製成本。輸出採固定格式與安全 MIME。

持久 job lease 60 秒、15 秒 heartbeat、fencing generation；最多 5 次指數退避加 jitter，永久格式錯誤不重試。逾時 kill 子程序群組，清理 temp；crash 後 janitor 清理過期目錄。審核等待不占用轉檔 semaphore。

quarantine/original/processed/thumbnails 分用途，original 只為短期封存，不公開、不長期保留。成功後刪原始／snapshot；拒絕檔案依政策清除。未完成 upload 24 小時內回收，multipart 若未來啟用必須 Abort 與 lifecycle；100MB V1 先單 PUT，重傳需新受控 session。

DB 成功、PUT 失敗：逾時取消及釋放 reservation。PUT 成功、DB 失敗：重試 complete，孤兒掃描以安全 grace period 回收。processed 成功、發布失敗：fence 驗證後重試或清理該 generation。刪除 storage 404 視為冪等成功；其他錯誤重試，不提前標 DELETED。

直傳無法僅靠前端保證儲存硬上限；必須對 R2 實測 Content-Length／簽名行為與超限處置。若無法證明公開流量成本上限，公開上傳 gate 不通過，需重新核准受控上傳 gateway。

