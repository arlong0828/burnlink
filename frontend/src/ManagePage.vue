<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import * as api from './api'
import LinkList from './LinkList.vue'
import { errorMessage, formatBytes, formatTime, statusText } from './messages'

const credential = ref('')
const media = ref<api.Media>()
const error = ref('')
const notice = ref('')
const busy = ref(false)
const confirming = ref(false)

async function run(action: () => Promise<void>) {
  busy.value = true
  error.value = notice.value = ''
  try {
    await action()
  } catch (cause) {
    error.value = errorMessage(cause)
    const code = cause instanceof api.ApiError ? cause.code : ''
    if (code === 'unauthenticated') media.value = undefined
    if (code === 'stale_version' && media.value) {
      media.value = await api.getMedia(media.value.media_id).catch(() => undefined)
    }
  } finally {
    busy.value = false
    confirming.value = false
  }
}

const open = () => run(async () => {
  const value = credential.value
  // Dropped before the request, whatever its result.
  credential.value = ''
  media.value = await api.openManagement(value)
})
const refresh = () => run(async () => {
  if (media.value) media.value = await api.getMedia(media.value.media_id)
})
// Errors were already shown by the action that caused the change.
async function reload() {
  if (media.value) media.value = await api.getMedia(media.value.media_id).catch(() => media.value)
}
const leave = () => run(async () => {
  await api.closeManagement()
  media.value = undefined
})
const remove = () => run(async () => {
  if (!media.value) return
  await api.deleteMedia(media.value)
  media.value = undefined
  notice.value = '已刪除。內容立即停止存取，儲存的檔案會在稍後清除。'
})

onBeforeUnmount(() => {
  if (media.value) api.closeManagement().catch(() => undefined)
})
</script>

<template>
  <h1 class="text-3xl font-semibold sm:text-4xl">管理內容</h1>
  <p v-if="error" role="alert" class="mt-6 text-danger">{{ error }}</p>
  <p v-if="notice" role="status" class="mt-6">{{ notice }}</p>

  <form v-if="!media" class="panel mt-8" @submit.prevent="open">
    <label class="block font-medium">
      管理憑證
      <input v-model.trim="credential" type="password" required autocomplete="off" spellcheck="false" class="field" />
    </label>
    <p class="mt-1 text-sm text-muted">上傳完成時顯示的那組憑證。遺失無法補發，內容會在到期後自動刪除。</p>
    <button type="submit" class="button mt-5" :disabled="busy || !credential">開啟</button>
  </form>

  <section v-else class="panel mt-8" aria-label="內容資訊">
    <dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2">
      <dt class="text-muted">類型</dt><dd>{{ media.kind === 'image' ? '圖片' : '影片' }}（{{ formatBytes(media.bytes) }}）</dd>
      <dt class="text-muted">狀態</dt><dd>{{ statusText[media.status] ?? media.status }}</dd>
      <dt class="text-muted">上傳時間</dt><dd>{{ formatTime(media.created_at) }}</dd>
      <dt class="text-muted">到期時間</dt><dd>{{ formatTime(media.expires_at) }}</dd>
    </dl>
    <div v-if="confirming" class="mt-6 border-t border-line pt-5">
      <p class="font-medium">確定刪除？刪除後無法復原，管理憑證也會失效。</p>
      <div class="mt-3 flex flex-wrap gap-3">
        <button type="button" class="button bg-danger hover:bg-danger" :disabled="busy" @click="remove">刪除內容</button>
        <button type="button" class="button-quiet" @click="confirming = false">保留</button>
      </div>
    </div>
    <div v-else class="mt-6 flex flex-wrap gap-3">
      <button type="button" class="button-quiet" :disabled="busy" @click="refresh">重新整理</button>
      <button type="button" class="button-quiet" :disabled="busy" @click="leave">結束管理</button>
      <button type="button" class="button-quiet text-danger" :disabled="busy" @click="confirming = true">刪除</button>
    </div>
  </section>
  <LinkList v-if="media" :media="media" :busy="busy" :run="run" @changed="reload" />
</template>
