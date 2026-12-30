<template>
  <h1 class="text-2xl font-semibold">使用須知</h1>
  <section v-for="{ title, items } in sections" :key="title" class="mt-8">
    <h2 class="font-semibold">{{ title }}</h2>
    <ul class="mt-2 space-y-2">
      <li v-for="item in items" :key="item">{{ item }}</li>
    </ul>
  </section>
  <p class="mt-10"><RouterLink to="/report" class="underline underline-offset-4">檢舉內容</RouterLink></p>
</template>

<script setup lang="ts">
const sections = [
  { title: '上傳者的責任', items: [
    '只能上傳你有權分享的內容，並自行承擔責任。',
    '禁止違法內容、兒少性影像、未經同意的私密影像、侵權內容與惡意程式。',
    '違規內容可能不經通知就停用或刪除。',
  ] },
  { title: '服務的限制', items: [
    '閱後即焚、停用與刪除只能停止之後的存取，無法收回對方已保存、截圖或翻拍的內容。',
    '不保證檔案安全無害，開啟他人分享的內容請自行判斷。',
    '不保證服務不中斷或內容不遺失，請自行保留原始檔案。',
    '離開上傳完成的頁面後，就無法再修改、停用或提早刪除。',
  ] },
  { title: '資料與隱私', items: [
    '內容到期後會自動刪除，最長保存 7 天。',
    '為了限制濫用，會使用必要的 Cookie，並處理由 IP 位址轉換而成的代碼。',
    '檢舉紀錄最多保留 90 天。',
    '網站使用 Cloudflare 的服務，連線與人機驗證資料也會由 Cloudflare 處理。',
  ] },
]
</script>
