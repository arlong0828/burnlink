<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import * as api from './api'
import { accept, checkFile, expiryOptions } from './files'
import { errorMessage, formatBytes, statusText } from './messages'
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
// The local file, so that looking at it neither loads anything nor spends a view.
const preview = ref('')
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
    preview.value = URL.createObjectURL(source)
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
function dropPreview() {
  URL.revokeObjectURL(preview.value)
  preview.value = ''
}
function again() {
  clearTimeout(timer)
  dropPreview()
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
  dropPreview()
  abort?.abort()
})
</script>

<template>
  <h1 class="sr-only">上傳檔案</h1>
  <p v-if="error" role="alert" class="mb-6 text-danger">{{ error }}</p>
  <button v-if="!session && error" type="button" class="button-quiet self-start" @click="start">重試</button>

  <p v-if="session && !session.upload_enabled" role="status">目前無法上傳</p>

  <section v-else-if="phase === 'done' && upload" aria-label="上傳結果">
    <p role="status" class="text-muted">{{ statusText[status] }}</p>
    <template v-if="!refused">
      <video v-if="file?.type.startsWith('video/')" :src="preview" controls playsinline aria-label="上傳的影片" class="mt-3 max-h-[45svh] w-full bg-soft object-contain"></video>
      <img v-else :src="preview" alt="上傳的圖片" class="mt-3 max-h-[45svh] w-full bg-soft object-contain" />
      <template v-if="link">
        <code data-testid="share-url" class="mt-3 block font-sans text-2xl font-semibold break-all select-all">{{ link.share_url.replace(/^https?:\/\//, '') }}</code>
        <button type="button" class="button mt-6 w-full" @click="copy('link', link.share_url)">{{ copied === 'link' ? '已複製' : '複製連結' }}</button>
      </template>
      <p v-else-if="linking" class="mt-3">正在建立連結</p>
      <button v-else type="button" class="button mt-6 w-full" @click="makeLink">重新建立連結</button>
      <div class="mt-12 border-t border-line pt-5 text-sm">
        <div class="flex items-center justify-between gap-4">
          <h2>管理憑證<span class="text-muted">（只顯示這一次）</span></h2>
          <button type="button" class="button-quiet" @click="copy('credential', upload.management_credential)">{{ copied === 'credential' ? '已複製' : '複製憑證' }}</button>
        </div>
        <code data-testid="credential" class="block font-sans break-all text-muted select-all">{{ upload.management_credential }}</code>
      </div>
    </template>
    <button type="button" class="button-quiet mt-8" :disabled="linking" @click="again">再傳一個</button>
  </section>

  <form v-else-if="session" @submit.prevent="submit">
    <fieldset :disabled="phase === 'sending'" class="min-w-0">
      <!-- The input covers the whole area, so files can also be dropped on it. -->
      <div class="relative grid h-52 place-content-center bg-soft px-6 text-center hover:bg-line has-focus-visible:outline-2 has-focus-visible:outline-offset-2">
        <input type="file" :accept="accept" required aria-label="圖片或影片" class="absolute inset-0 cursor-pointer opacity-0" @change="choose" />
        <p class="line-clamp-2 text-xl font-semibold break-all">{{ file?.name ?? '選擇圖片或影片' }}</p>
        <p class="mt-1 text-sm text-muted">
          {{ file ? formatBytes(file.size) : `圖片 ${formatBytes(session.image_max_bytes)}，影片 ${formatBytes(session.video_max_bytes)} 以內` }}
        </p>
      </div>
      <div class="mt-4">
        <label class="row">
          <span>保存</span>
          <select v-model="expiry">
            <option v-for="option in expiries" :key="option.seconds" :value="option.seconds">{{ option.label }}</option>
          </select>
        </label>
        <LinkFields ref="linkFields" />
        <label class="row">
          <span>邀請碼</span>
          <input v-model.trim="invite" type="password" required autocomplete="off" />
        </label>
      </div>
      <label class="mt-6 flex items-start gap-3">
        <input v-model="accepted" type="checkbox" required class="mt-0.5 size-5 shrink-0 accent-ink" />
        <span>我有權分享這個檔案，內容不違法，也沒有未經同意的私密影像，並同意使用須知</span>
      </label>
      <TurnstileCheck ref="turnstile" v-model="challenge" :site-key="session.turnstile_site_key" class="mt-6" />
    </fieldset>
    <div v-if="phase === 'sending'" class="mt-6">
      <div class="fuse" role="progressbar" aria-label="上傳進度" aria-valuemin="0" aria-valuemax="100" :aria-valuenow="Math.floor(progress * 100)">
        <div :style="{ transform: `scaleX(${progress})` }"></div>
      </div>
      <div class="mt-2 flex items-center justify-between">
        <p>{{ progress < 1 ? `${Math.floor(progress * 100)}%` : '即將完成' }}</p>
        <button type="button" class="button-quiet" @click="abort?.abort()">取消上傳</button>
      </div>
    </div>
    <button v-else type="submit" class="button mt-6 w-full" :disabled="!ready">上傳</button>
  </form>
</template>
