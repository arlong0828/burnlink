<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import * as api from './api'
import { accept, checkFile, expiryOptions } from './files'
import { errorMessage, formatBytes, formatTime, statusText } from './messages'
import LinkFields from './LinkFields.vue'
import LinkList from './LinkList.vue'
import { addRecent, clearRecent, dropRecent, loadRecent, setThumbnail, type Recent } from './recent'
import ThumbImage from './ThumbImage.vue'
import { thumbnail } from './thumbnail'
import TurnstileCheck from './TurnstileCheck.vue'
import VisitList from './VisitList.vue'

const session = ref<api.Session>()
const file = ref<File>()
const expiry = ref(3600)
const invite = ref('')
const challenge = ref('')
const accepted = ref(false)
const error = ref('')
const phase = ref<'form' | 'sending' | 'done'>('form')
const progress = ref(0)
// The credential must never reach the URL or a log.
const upload = ref<Pick<Recent, 'upload_id' | 'media_expires_at' | 'management_credential'>>()
const recent = ref(loadRecent())
// Shown once the content has ended.
const visits = ref<api.Visit[]>([])
const status = ref<api.UploadState>('awaiting_upload')
// The local file, so that looking at it neither loads anything nor spends a view.
const preview = ref('')
// Holds the links. Everything the uploader can still change is on this page.
const media = ref<api.Media>()
const copied = ref(false)
const busy = ref(false)
const confirming = ref(false)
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
const remembered = computed(() =>
  recent.value.find((entry) => entry.management_credential === upload.value?.management_credential))
const uncopied = computed(() => phase.value === 'done' && !refused.value && !copied.value && !remembered.value)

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
    recent.value = addRecent({
      name: source.name, uploaded_at: new Date().toISOString(), media_expires_at: started.media_expires_at,
      upload_id: started.upload_id, management_credential: started.management_credential,
    })
    preview.value = URL.createObjectURL(source)
    void remember(source, started.management_credential)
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
      if (media.value) await reload()
      else if (upload.value) status.value = (await api.uploadStatus(upload.value.upload_id)).status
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
    const opened = await api.openManagement(upload.value.management_credential)
    // The key makes repeating safe, also when only the last request failed.
    await api.createLink(opened.media_id, linkSettings, linkKey)
    display(await api.getMedia(opened.media_id))
    linkSettings = undefined
  } catch (cause) {
    error.value = errorMessage(cause)
  } finally {
    linking.value = false
  }
}

const lostAccess = (cause: unknown) =>
  cause instanceof api.ApiError && (cause.code === 'unauthenticated' || cause.code === 'not_found')
/** The access to manage runs out after a while, or another tab replaces it, so it is renewed once. */
async function managing<T>(action: () => Promise<T>): Promise<T> {
  try {
    return await action()
  } catch (cause) {
    if (!lostAccess(cause) || !upload.value) throw cause
    await api.openManagement(upload.value.management_credential)
    return action()
  }
}
async function remember(source: File, credential: string) {
  const image = await thumbnail(source)
  if (image) recent.value = setThumbnail(credential, image)
}

function display(current: api.Media) {
  media.value = current
  const names: Record<string, api.UploadState> = { pending: 'awaiting_upload', review: 'in_review' }
  status.value = names[current.status] ?? current.status as api.UploadState
}
function gone() {
  clearTimeout(timer)
  media.value = undefined
  status.value = 'cancelled'
}
/** Burned or expired: only the list of views is left. */
async function ended() {
  gone()
  const credential = upload.value?.management_credential
  if (!credential) return
  try {
    const history = await api.viewHistory(credential)
    if (upload.value?.management_credential === credential) visits.value = history.visits
  } catch (cause) {
    if (lostAccess(cause)) recent.value = dropRecent(credential)
  }
}
async function reopen(entry: Recent) {
  busy.value = true
  error.value = ''
  try {
    upload.value = entry
    display(await api.openManagement(entry.management_credential))
    copied.value = true
    phase.value = 'done'
    if (status.value === 'processing' || status.value === 'in_review') poll()
  } catch (cause) {
    if (lostAccess(cause)) {
      await ended()
      phase.value = 'done'
    } else error.value = errorMessage(cause)
  } finally {
    busy.value = false
  }
}

async function run(action: () => Promise<void>) {
  busy.value = true
  error.value = ''
  try {
    await managing(action)
  } catch (cause) {
    if (lostAccess(cause)) await ended()
    else error.value = errorMessage(cause)
    if (cause instanceof api.ApiError && cause.code === 'stale_version') await reload()
  } finally {
    busy.value = false
    confirming.value = false
  }
}
const refresh = () => run(async () => {
  if (media.value) display(await api.getMedia(media.value.media_id))
})
/** Errors were already shown by the action that caused the change. */
async function reload() {
  const id = media.value?.media_id
  if (!id) return
  try {
    const current = await managing(() => api.getMedia(id))
    if (media.value?.media_id === id) display(current)
  } catch (cause) {
    if (lostAccess(cause)) await ended()
  }
}
const remove = () => run(async () => {
  if (!media.value) return
  await api.deleteMedia(media.value)
  gone()
  if (upload.value) recent.value = dropRecent(upload.value.management_credential)
})
function onCopy(succeeded: boolean) {
  copied.value ||= succeeded
  error.value = succeeded ? '' : '無法自動複製，請手動選取。'
}
/** Shows the current number of views when the uploader comes back to this tab. */
const visibility = () => { if (!document.hidden && phase.value === 'done') void reload() }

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
  copied.value = false
  if (media.value) api.closeManagement().catch(() => undefined)
  media.value = linkSettings = undefined
  visits.value = []
  recent.value = loadRecent()
  error.value = ''
  phase.value = 'form'
}

onMounted(() => {
  window.addEventListener('beforeunload', warn)
  document.addEventListener('visibilitychange', visibility)
  start()
})
onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', warn)
  document.removeEventListener('visibilitychange', visibility)
  if (media.value) api.closeManagement().catch(() => undefined)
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
    <p role="status" class="text-muted">{{ statusText[status] }}<template v-if="!refused">，{{ formatTime(upload.media_expires_at) }} 到期</template></p>
    <template v-if="!refused">
      <template v-if="preview">
      <video v-if="file?.type.startsWith('video/')" :src="preview" controls playsinline aria-label="上傳的影片" class="mt-3 max-h-[45svh] w-full bg-soft object-contain"></video>
      <img v-else :src="preview" alt="上傳的圖片" class="mt-3 max-h-[45svh] w-full bg-soft object-contain" />
      </template>
      <ThumbImage v-else-if="remembered?.thumbnail" :data="remembered.thumbnail" alt="上傳內容的縮圖" class="mt-3 max-h-[45svh] w-full bg-soft object-contain" />
      <LinkList v-if="media" :media="media" :busy="busy" :run="run" @changed="reload" @copied="onCopy" />
      <p v-else-if="linking" class="mt-3">正在建立連結</p>
      <button v-else type="button" class="button mt-6 w-full" @click="makeLink">重新建立連結</button>
      <div v-if="media" class="mt-8">
        <template v-if="confirming">
          <p>確定刪除？無法復原。</p>
          <div class="mt-3 flex gap-6">
            <button type="button" class="button bg-danger hover:bg-danger" :disabled="busy" @click="remove">刪除內容</button>
            <button type="button" class="button-quiet" @click="confirming = false">取消</button>
          </div>
        </template>
        <div v-else class="flex gap-6">
          <button type="button" class="button-quiet" :disabled="busy" @click="refresh">重新整理</button>
          <button type="button" class="button-quiet text-danger" :disabled="busy" @click="confirming = true">刪除</button>
        </div>
        <p class="mt-2 text-sm text-muted">{{ remembered ? '之後可從「最近上傳」回來' : '離開此頁後，就無法再修改或刪除' }}</p>
      </div>
    </template>
    <template v-else>
      <ThumbImage v-if="remembered?.thumbnail" :data="remembered.thumbnail" alt="上傳內容的縮圖" class="mt-3 max-h-[45svh] w-full bg-soft object-contain" />
      <VisitList :visits="visits" />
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
  <section v-if="phase === 'form' && recent.length" class="mt-14" aria-label="最近上傳">
    <div class="flex items-center justify-between">
      <h2 class="font-semibold">最近上傳</h2>
      <button type="button" class="button-quiet text-sm text-muted" @click="recent = clearRecent()">清除紀錄</button>
    </div>
    <ul class="border-t border-line">
      <li v-for="entry in recent" :key="entry.management_credential" class="border-b border-line">
        <button type="button" class="flex min-h-18 w-full cursor-pointer items-center gap-4 py-2 text-left hover:underline" :disabled="busy" @click="reopen(entry)">
          <ThumbImage v-if="entry.thumbnail" :key="entry.thumbnail.length" :data="entry.thumbnail" alt="" class="size-14 shrink-0 bg-soft object-cover" />
          <span v-else class="size-14 shrink-0 bg-soft"></span>
          <span class="flex-1 truncate">{{ entry.name }}</span>
          <span class="shrink-0 text-sm text-muted">{{ formatTime(entry.uploaded_at) }}</span>
        </button>
      </li>
    </ul>
  </section>
</template>
