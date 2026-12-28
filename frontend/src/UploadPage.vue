<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import * as api from './api'
import { accept, checkFile, expiryOptions } from './files'
import { errorMessage, formatBytes, formatTime, statusText } from './messages'
import LinkFields from './LinkFields.vue'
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
const copied = ref<'' | 'link' | 'credential'>('')
const link = ref<api.ShareLink>()
const linking = ref(false)
const linkFields = useTemplateRef('linkFields')
// Kept until the link exists, so that creating it can be repeated.
let linkSettings: api.NewLink | undefined
let linkKey = ''
const turnstile = useTemplateRef('turnstile')
let abort: AbortController | undefined
let timer: ReturnType<typeof setTimeout> | undefined
// Kept across retries, so a lost response cannot reserve quota twice.
let idempotencyKey = ''

const expiries = computed(() => expiryOptions(session.value?.max_retention_seconds ?? 0))
const ready = computed(() => file.value && invite.value && challenge.value && accepted.value)
const refused = computed(() => status.value === 'rejected' || status.value === 'cancelled')
const uncopied = computed(() => phase.value === 'done' && !refused.value && !copied.value)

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
  const settings = linkFields.value?.create()
  if (!source || !limits || !ready.value || !settings) return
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
    linkSettings = settings
    linkKey = crypto.randomUUID()
    phase.value = 'done'
    poll()
    void makeLink()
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

/** The file is already stored, so a failure here only offers to try again. */
async function makeLink() {
  if (!upload.value || !linkSettings || linking.value) return
  linking.value = true
  error.value = ''
  try {
    const media = await api.openManagement(upload.value.management_credential)
    let created: api.ShareLink
    try {
      created = await api.createLink(media.media_id, linkSettings, linkKey)
    } finally {
      // Awaited, or a late answer could end a session opened on the management page.
      await api.closeManagement().catch(() => undefined)
    }
    link.value = created
    linkSettings = undefined
  } catch (cause) {
    error.value = errorMessage(cause)
  } finally {
    linking.value = false
  }
}

async function copy(what: 'link' | 'credential', text: string) {
  error.value = ''
  try {
    await navigator.clipboard.writeText(text)
    copied.value = what
  } catch {
    error.value = '無法自動複製，請手動選取。'
  }
}

function warn(event: BeforeUnloadEvent) {
  if (uncopied.value || phase.value === 'sending') event.preventDefault()
}
function again() {
  clearTimeout(timer)
  upload.value = undefined
  file.value = undefined
  challenge.value = ''
  copied.value = ''
  link.value = linkSettings = undefined
  error.value = ''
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
  <p class="mt-4 text-muted">不需要帳號。上傳後會直接得到分享連結，傳給對方就能觀看。</p>

  <p v-if="error" role="alert" class="mt-6 text-danger">{{ error }}</p>
  <button v-if="!session && error" type="button" class="button-quiet mt-3" @click="start">重試</button>

  <section v-if="session && !session.upload_enabled" class="panel mt-8" role="status">
    <h2 class="text-xl font-semibold">上傳尚未開放</h2>
    <p class="mt-2">已上傳的內容仍可用管理憑證查看與刪除。</p>
  </section>

  <section v-else-if="phase === 'done' && upload" class="panel mt-8" aria-labelledby="done-title">
    <h2 id="done-title" class="text-xl font-semibold">{{ refused ? '無法分享這個檔案' : '分享連結' }}</h2>
    <p class="mt-2" role="status">目前狀態：{{ statusText[status] }}</p>
    <template v-if="!refused">
      <p class="mt-1 text-muted">
        {{ status === 'ready' ? '' : '現在就能複製連結，但通過檢查後對方才打得開。' }}保存至 {{ formatTime(upload.media_expires_at) }}。
      </p>
      <template v-if="link">
        <code data-testid="share-url" class="mt-4 block rounded-lg bg-paper p-3 break-all select-all">{{ link.share_url }}</code>
        <button type="button" class="button mt-3" @click="copy('link', link.share_url)">{{ copied === 'link' ? '已複製' : '複製連結' }}</button>
      </template>
      <p v-else-if="linking" class="mt-4">正在建立連結</p>
      <button v-else type="button" class="button mt-4" @click="makeLink">重新建立連結</button>
      <div class="mt-8 border-t border-line pt-5">
        <h3 class="font-semibold">管理憑證</h3>
        <p class="mt-1 text-sm text-muted">之後想停用連結、提早刪除或查看觀看次數時才需要。只會顯示這一次，遺失無法補發，也不要傳給觀看者。</p>
        <code data-testid="credential" class="mt-3 block rounded-lg bg-paper p-3 text-sm break-all select-all">{{ upload.management_credential }}</code>
        <button type="button" class="button-quiet mt-3" @click="copy('credential', upload.management_credential)">{{ copied === 'credential' ? '已複製' : '複製憑證' }}</button>
      </div>
    </template>
    <button type="button" class="button-quiet mt-6" :disabled="linking" @click="again">上傳另一個檔案</button>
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
      <LinkFields ref="linkFields" />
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
