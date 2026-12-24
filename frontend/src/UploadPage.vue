<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import * as api from './api'
import { accept, checkFile, expiryOptions } from './files'
import { errorMessage, formatBytes, formatTime, statusText } from './messages'
import TurnstileCheck from './TurnstileCheck.vue'

const session = ref<api.Session>()
const file = ref<File>()
const expiry = ref(3600)
const invite = ref('')
const challenge = ref('')
const accepted = ref(false)
const error = ref('')
const phase = ref<'form' | 'sending' | 'done'>('form')
const progress = ref(0)
// Component state only: the credential must never reach storage, the URL or a log.
const upload = ref<api.StartedUpload>()
const status = ref<api.UploadState>('awaiting_upload')
const saved = ref(false)
const copied = ref(false)
const turnstile = useTemplateRef('turnstile')
let abort: AbortController | undefined
let timer: ReturnType<typeof setTimeout> | undefined
// Kept across retries, so a lost response cannot reserve quota twice.
let idempotencyKey = ''

const expiries = computed(() => expiryOptions(session.value?.max_retention_seconds ?? 0))
const ready = computed(() => file.value && invite.value && challenge.value && accepted.value)
const mustSave = computed(() => phase.value === 'done' && status.value !== 'cancelled' && !saved.value)

async function start() {
  error.value = ''
  try {
    session.value = await api.startSession()
  } catch (cause) {
    error.value = errorMessage(cause)
  }
}

function choose(event: Event) {
  const chosen = (event.target as HTMLInputElement).files?.[0]
  file.value = undefined
  error.value = ''
  idempotencyKey = crypto.randomUUID()
  if (!chosen || !session.value) return
  const result = checkFile(chosen, session.value)
  if ('error' in result) error.value = errorMessage(new api.ApiError(result.error))
  else file.value = chosen
}

async function submit() {
  const [source, limits] = [file.value, session.value]
  if (!source || !limits || !ready.value) return
  const checked = checkFile(source, limits)
  if ('error' in checked) return
  error.value = ''
  progress.value = 0
  phase.value = 'sending'
  abort = new AbortController()
  let started: api.StartedUpload | undefined
  try {
    started = await api.initUpload({
      filename: source.name,
      mime: checked.mime,
      bytes: source.size,
      expires_in_seconds: expiry.value,
      turnstile_token: challenge.value,
      invite: invite.value,
    }, idempotencyKey)
    if (abort.signal.aborted) throw new api.ApiError('aborted')
    await api.putFile(started, source, abort.signal, (ratio) => { progress.value = ratio })
    status.value = (await api.completeUpload(started.upload_id)).status
    upload.value = started
    phase.value = 'done'
    poll()
  } catch (cause) {
    // Aborted uploads are released right away instead of waiting for their expiry.
    if (started) {
      api.cancelUpload(started.upload_id).catch(() => undefined)
      idempotencyKey = crypto.randomUUID()
    }
    const cancelled = cause instanceof api.ApiError && cause.code === 'aborted'
    error.value = cancelled ? '' : errorMessage(cause)
    phase.value = 'form'
    turnstile.value?.reset()
  } finally {
    abort = undefined
  }
}

function poll() {
  timer = setTimeout(async () => {
    try {
      if (upload.value) status.value = (await api.uploadStatus(upload.value.upload_id)).status
    } catch { /* The next round tries again. */ }
    if (status.value === 'processing' || status.value === 'in_review') poll()
  }, 5000)
}

async function copy() {
  if (!upload.value) return
  try {
    await navigator.clipboard.writeText(upload.value.management_credential)
    copied.value = true
  } catch {
    error.value = '無法自動複製，請手動選取憑證。'
  }
}

function warn(event: BeforeUnloadEvent) {
  if (mustSave.value || phase.value === 'sending') event.preventDefault()
}
function again() {
  clearTimeout(timer)
  upload.value = undefined
  file.value = undefined
  challenge.value = ''
  saved.value = copied.value = false
  phase.value = 'form'
}

onMounted(() => {
  window.addEventListener('beforeunload', warn)
  start()
})
onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', warn)
  clearTimeout(timer)
  abort?.abort()
})
</script>

<template>
  <h1 class="text-3xl leading-tight font-semibold text-balance sm:text-4xl">分享片刻，由你決定存取期限。</h1>
  <p class="mt-4 text-muted">不需要帳號。上傳後會得到一組管理憑證，只有持有憑證的人能管理內容。</p>

  <p v-if="error" role="alert" class="mt-6 text-danger">{{ error }}</p>
  <button v-if="!session && error" type="button" class="button-quiet mt-3" @click="start">重試</button>

  <section v-if="session && !session.upload_enabled" class="panel mt-8" role="status">
    <h2 class="text-xl font-semibold">上傳尚未開放</h2>
    <p class="mt-2">已上傳的內容仍可用管理憑證查看與刪除。</p>
  </section>

  <section v-else-if="phase === 'done' && upload" class="panel mt-8" aria-labelledby="done-title">
    <h2 id="done-title" class="text-xl font-semibold">檔案已收到</h2>
    <p class="mt-2" role="status">目前狀態：{{ statusText[status] }}</p>
    <p class="mt-1 text-muted">保存至 {{ formatTime(upload.media_expires_at) }}。通過安全檢查前不會公開。</p>
    <template v-if="status !== 'cancelled'">
      <h3 class="mt-6 font-semibold">管理憑證</h3>
      <p>只會顯示這一次，遺失無法補發。請存進密碼管理器，不要傳給觀看者。</p>
      <code data-testid="credential" class="mt-3 block rounded-lg bg-paper p-3 break-all select-all">{{ upload.management_credential }}</code>
      <button type="button" class="button mt-3" @click="copy">{{ copied ? '已複製' : '複製憑證' }}</button>
      <label class="mt-4 flex items-center gap-2">
        <input v-model="saved" type="checkbox" class="size-5 accent-brand" /> 我已保存管理憑證
      </label>
    </template>
    <button type="button" class="button-quiet mt-6" :disabled="mustSave" @click="again">上傳另一個檔案</button>
  </section>

  <form v-else-if="session" class="panel mt-8 space-y-6" @submit.prevent="submit">
    <fieldset :disabled="phase === 'sending'" class="space-y-6">
      <label class="block font-medium">
        圖片或影片
        <input type="file" :accept="accept" required class="field file:mr-4 file:rounded-md file:border-0 file:bg-paper file:px-3 file:py-1" @change="choose" />
        <span class="mt-1 block text-sm font-normal text-muted">
          圖片 JPEG、PNG、WebP，上限 {{ formatBytes(session.image_max_bytes) }}；影片 MP4、MOV、WebM，上限 {{ formatBytes(session.video_max_bytes) }}
        </span>
      </label>
      <label class="block font-medium">
        保存期限
        <select v-model="expiry" class="field">
          <option v-for="option in expiries" :key="option.seconds" :value="option.seconds">{{ option.label }}</option>
        </select>
      </label>
      <label class="block font-medium">
        邀請碼
        <input v-model.trim="invite" type="password" required autocomplete="off" class="field" />
        <span class="mt-1 block text-sm font-normal text-muted">目前為封閉測試，需要邀請碼才能上傳。</span>
      </label>
      <label class="flex items-start gap-2">
        <input v-model="accepted" type="checkbox" required class="mt-1 size-5 shrink-0 accent-brand" />
        <span>我有權分享這個檔案，內容不違法，也沒有未經同意的私密影像。平台會保留必要的安全紀錄。</span>
      </label>
      <TurnstileCheck ref="turnstile" v-model="challenge" :site-key="session.turnstile_site_key" />
    </fieldset>
    <div v-if="phase === 'sending'">
      <progress class="h-2 w-full accent-brand" :value="progress" max="1" aria-label="上傳進度"></progress>
      <p class="mt-1">{{ progress < 1 ? `傳送中 ${Math.floor(progress * 100)}%` : '正在確認檔案' }}</p>
      <button type="button" class="button-quiet mt-3" @click="abort?.abort()">取消上傳</button>
    </div>
    <button v-else type="submit" class="button w-full sm:w-auto" :disabled="!ready">上傳檔案</button>
  </form>

  <p class="mt-8 text-sm text-muted">閱後即焚只能停止之後的存取，無法收回觀看者已保存的內容。依法須保全的資料會隔離保存。</p>
</template>
