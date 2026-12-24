# 閱後即焚規格

狀態：Phase 0 提案，未實作。伺服器 UTC 為權威；只允許 null、3、5、10、15 秒。burn 啟用時 max_views=1。

GET／HEAD／預覽不能消耗觀看權。POST open 必須有同源檢查、CSRF、匿名 HttpOnly Session、必要密碼授權與 Idempotency-Key。交易以固定 media→link 鎖順序，檢查媒體 ready、審核通過、未刪除、期限及連結版本。READY→CLAIMED→VIEWING 在同筆交易完成；CLAIMED 不單獨提交。條件更新 affected_rows 必須為 1，同交易增加 views、建立 view_session 與固定 burn_at，失敗全部 rollback。

普通連結可在 VIEWING 再建立 Session，但必須原子檢查 max_views。單次連結只允許原有 Session 重試。冪等鍵綁匿名 Session、link、request hash；相同鍵不同 payload 回 409。回應遺失時，同匿名 cookie 可查回已建立 Session，重新簽發受限 cookie，不保存明文 Token。不同匿名 Session 不可查回。

Session 截止為 min(session TTL、link expiry、media expiry、burn_at)。重新整理、關閉頁面、變更 client clock 都不得重設。更新密碼／保護設定使 authorization_version 增加並撤銷既有 Session；已開始 burn 不可延長或恢復。

Gateway 每次請求查 MySQL；已達期限立即拒絕，即使批次清理尚未更新狀態。活動串流使用 DB 時間推導保守 monotonic deadline，每次送出 chunk 前檢查，並由共用檢查器每 100ms 以一次查詢確認所有活動 Session；最近一次成功確認超過 450ms 即中止，因此查詢失敗或過慢都 fail closed。截止時取消上游讀取與 response body，禁止後續 application chunk。不得聲稱已在 socket、proxy 或客戶端的資料會消失。撤銷偵測目標 500ms，須在指定負載測試證明；超時停止傳輸。

每 Session 最多兩條串流，每條 64KiB application buffer；Range 單一範圍最多 1MiB，拒絕多範圍，無 Range 仍須流量與總時限限制。代理關閉 buffering、cache、compression；前端 preload=none 只是輔助。

背景批次依 burn_at／expires_at 索引更新 BURNED／EXPIRED，支援重試。REVOKED 不可恢復。連結終結不直接刪媒體；持有 media row lock 確認無其他有效連結、無有效 Session，再標記 DELETE_PENDING 並建立刪除任務。同一鎖保護新建連結，避免競爭。媒體手動刪除先撤銷全部連結與 Session。實體刪除成功才標記 DELETED。

必要測試：100 個獨立 Session 同時 open 只有一個成功；同鍵重試不重算；3/5/10/15 秒、重啟、DB 故障、慢讀、斷線、Range、回應遺失、共用媒體、proxy buffering 全部涵蓋。不可為每連結建立永久 Tokio timer；只對活動請求設短期 deadline。
