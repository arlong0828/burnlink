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
  notice.value = '已刪除'
})

onBeforeUnmount(() => {
  if (media.value) api.closeManagement().catch(() => undefined)
})
</script>

<template>
  <h1 class="sr-only">管理內容</h1>
  <p v-if="error" role="alert" class="mb-6 text-danger">{{ error }}</p>
  <p v-if="notice" role="status" class="mb-6">{{ notice }}</p>

  <form v-if="!media" @submit.prevent="open">
    <label class="row">
      <span>管理憑證</span>
      <input v-model.trim="credential" type="password" required autocomplete="off" spellcheck="false" />
    </label>
    <button type="submit" class="button mt-6 w-full" :disabled="busy || !credential">開啟</button>
  </form>

  <section v-else aria-label="內容資訊">
    <h2 class="text-2xl font-semibold">{{ media.kind === 'image' ? '圖片' : '影片' }}（{{ formatBytes(media.bytes) }}）</h2>
    <p class="mt-1 text-muted">{{ statusText[media.status] ?? media.status }}，{{ formatTime(media.expires_at) }} 到期</p>
    <div v-if="confirming" class="mt-4">
      <p>確定刪除？無法復原。</p>
      <div class="mt-3 flex gap-6">
        <button type="button" class="button bg-danger hover:bg-danger" :disabled="busy" @click="remove">刪除內容</button>
        <button type="button" class="button-quiet" @click="confirming = false">取消</button>
      </div>
    </div>
    <div v-else class="mt-2 flex gap-6">
      <button type="button" class="button-quiet" :disabled="busy" @click="refresh">重新整理</button>
      <button type="button" class="button-quiet" :disabled="busy" @click="leave">離開</button>
      <button type="button" class="button-quiet text-danger" :disabled="busy" @click="confirming = true">刪除</button>
    </div>
  </section>
  <LinkList v-if="media" :media="media" :busy="busy" :run="run" @changed="reload" />
</template>
