<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import * as api from './api'
import { endsAt, formatRemaining } from './countdown'
import { errorMessage } from './messages'

const props = defineProps<{ code: string }>()

const phase = ref<'checking' | 'unavailable' | 'prompt' | 'password' | 'viewing' | 'ended'>('checking')
const error = ref('')
const busy = ref(false)
const password = ref('')
const view = ref<api.View>()
const remaining = ref(0)
const hidden = ref(false)
const loading = ref(true)
const attempt = ref(0)
const mark = ref({ x: 10, y: 10 })
const serverTime = ref('')
const video = useTemplateRef('video')
// Reused when a response got lost, so the view is not spent twice.
let idempotencyKey = crypto.randomUUID()
let deadline = 0
let serverStart = 0
let localStart = 0
let ticker: ReturnType<typeof setInterval> | undefined
let retries = 0

const address = computed(() => `${location.origin}/s/${props.code}`)
const src = computed(() => api.streamUrl(props.code, attempt.value))

function code(cause: unknown) {
  return cause instanceof api.ApiError ? cause.code : ''
}

async function check() {
  phase.value = 'checking'
  error.value = ''
  let seen = false
  try {
    // A running session survives a reload; the server keeps its deadline.
    // Opening again here could start another view that nobody asked for.
    const requested = performance.now()
    return start(await api.viewSession(props.code), requested)
  } catch (cause) {
    if (code(cause) !== 'session_ended' && code(cause) !== 'not_found') return fail(cause)
    seen = code(cause) === 'session_ended'
  }
  try {
    await api.checkShare(props.code)
    // Watching again is a new view.
    idempotencyKey = crypto.randomUUID()
    phase.value = 'prompt'
  } catch (cause) {
    if (seen && code(cause) === 'not_found') end()
    else fail(cause)
  }
}

function fail(cause: unknown) {
  phase.value = 'unavailable'
  error.value = code(cause) === 'not_found' ? '' : errorMessage(cause)
}

function start(current: api.View, requested: number) {
  view.value = current
  deadline = endsAt(current, requested)
  serverStart = Date.parse(current.server_now)
  localStart = performance.now()
  retries = 0
  loading.value = true
  attempt.value += 1
  phase.value = 'viewing'
  clearInterval(ticker)
  ticker = setInterval(tick, 100)
  tick()
}

async function open() {
  busy.value = true
  error.value = ''
  const requested = performance.now()
  try {
    start(await api.openShare(props.code, idempotencyKey), requested)
  } catch (cause) {
    if (code(cause) === 'password_required') phase.value = 'password'
    else if (code(cause) === 'session_ended') end()
    else if (code(cause) === 'not_found') fail(cause)
    else {
      error.value = errorMessage(cause)
    }
  } finally {
    busy.value = false
  }
}

async function submitPassword() {
  const value = password.value
  password.value = ''
  busy.value = true
  error.value = ''
  try {
    await api.verifyShare(props.code, value)
    await open()
  } catch (cause) {
    if (code(cause) === 'not_found') fail(cause)
    else error.value = errorMessage(cause)
  } finally {
    busy.value = false
  }
}

function tick() {
  const now = performance.now()
  remaining.value = deadline - now
  if (remaining.value <= 0) return end()
  const elapsed = now - localStart
  serverTime.value = new Date(serverStart + elapsed).toLocaleTimeString('zh-TW', { hour12: false })
  // Moves every few seconds, slowly enough to stay readable.
  const step = Math.floor(elapsed / 4000)
  mark.value = { x: 5 + (step * 37) % 50, y: 8 + (step * 53) % 75 }
}

function end() {
  clearInterval(ticker)
  // Removing the elements drops what the page still shows and stops loading.
  video.value?.pause()
  view.value = undefined
  phase.value = 'ended'
}

/** A cut connection usually means that access ended; ask before trying again. */
async function broken() {
  if (phase.value !== 'viewing') return
  try {
    await api.viewSession(props.code)
    if (retries++ < 2) attempt.value += 1
    else error.value = '內容載入失敗。'
  } catch (cause) {
    if (code(cause) === 'session_ended') end()
    else error.value = errorMessage(cause)
  }
}

function hide() {
  hidden.value = true
  video.value?.pause()
}
/** The countdown went on meanwhile, so the server decides whether anything may be shown. */
async function show() {
  if (phase.value !== 'viewing') return void (hidden.value = false)
  try {
    const requested = performance.now()
    deadline = endsAt(await api.viewSession(props.code), requested)
    hidden.value = false
  } catch (cause) {
    if (code(cause) === 'session_ended') {
      hidden.value = false
      end()
    }
  }
}
const visibility = () => document.hidden ? hide() : show()

onMounted(() => {
  document.addEventListener('visibilitychange', visibility)
  window.addEventListener('pagehide', hide)
  window.addEventListener('pageshow', show)
  check()
})
onBeforeUnmount(() => {
  document.removeEventListener('visibilitychange', visibility)
  window.removeEventListener('pagehide', hide)
  window.removeEventListener('pageshow', show)
  clearInterval(ticker)
})
</script>

<template>
  <p v-if="phase === 'checking'" role="status">正在確認連結</p>

  <template v-else-if="phase === 'unavailable'">
    <h1 class="text-3xl font-semibold">{{ error ? '目前無法開啟' : '這個連結無法使用' }}</h1>
    <p class="mt-4" role="alert">{{ error || '連結可能已用完、到期、停用，或內容還在檢查中。' }}</p>
    <button type="button" class="button-quiet mt-5" @click="check">再試一次</button>
  </template>

  <section v-else-if="phase === 'prompt'" class="panel">
    <h1 class="text-2xl font-semibold">有人與你分享了內容</h1>
    <p class="mt-3">這個連結可能只能觀看一次，而且有時間限制。按下「開始觀看」後就會計入次數並開始倒數，重新整理也不會重來。</p>
    <p v-if="error" role="alert" class="mt-3 text-danger">{{ error }}</p>
    <button type="button" class="button mt-5" :disabled="busy" @click="open">開始觀看</button>
  </section>

  <form v-else-if="phase === 'password'" class="panel" @submit.prevent="submitPassword">
    <h1 class="text-2xl font-semibold">需要密碼</h1>
    <p class="mt-3">密碼正確後會立刻開始觀看與倒數。</p>
    <label class="mt-4 block font-medium">
      觀看密碼
      <input v-model="password" type="password" required autocomplete="off" class="field" />
    </label>
    <p v-if="error" role="alert" class="mt-3 text-danger">{{ error }}</p>
    <button type="submit" class="button mt-5" :disabled="busy || !password">開始觀看</button>
  </form>

  <section v-else-if="phase === 'viewing' && view" aria-label="觀看內容">
    <p class="flex flex-wrap justify-between gap-2">
      <span>{{ view.burn_at ? '閱後即焚' : '觀看時間' }}</span>
      <span role="timer" data-testid="remaining">剩餘 {{ formatRemaining(remaining) }}</span>
    </p>
    <p v-if="error" role="alert" class="mt-2 text-danger">{{ error }}</p>
    <div class="relative mt-3 min-h-40 overflow-hidden rounded-xl bg-ink select-none" data-testid="stage" @contextmenu.prevent @dragstart.prevent>
      <p v-if="loading && view.kind === 'image'" class="absolute inset-0 grid place-content-center text-white">載入中</p>
      <div :class="{ invisible: hidden }">
        <img v-if="view.kind === 'image'" :key="attempt" :src="src" :width="view.width ?? undefined" :height="view.height ?? undefined" alt="分享的圖片" draggable="false" class="mx-auto h-auto max-h-[75svh] w-auto max-w-full" @load="loading = false" @error="broken" />
        <video v-else ref="video" :key="attempt" :src="src" :width="view.width ?? undefined" :height="view.height ?? undefined" preload="none" controls playsinline disablepictureinpicture disableremoteplayback controlslist="nodownload noremoteplayback" class="mx-auto h-auto max-h-[75svh] w-auto max-w-full" @error="broken"></video>
        <p aria-hidden="true" data-testid="watermark" class="pointer-events-none absolute text-sm text-white/70 [text-shadow:0_0_3px_black]" :style="{ left: `${mark.x}%`, top: `${mark.y}%` }">
          SecureLink {{ view.viewer_alias }} {{ serverTime }}
        </p>
      </div>
      <p v-if="hidden" class="absolute inset-0 grid place-content-center text-white">已暫時遮蔽，倒數仍在進行</p>
    </div>
    <a v-if="view.download_assistance" :href="src" download class="button-quiet mt-4">下載</a>
  </section>

  <template v-else>
    <h1 class="text-3xl font-semibold">觀看已結束</h1>
    <p class="mt-4" role="status">伺服器已停止提供這次觀看的內容。這無法收回觀看期間已被保存或截圖的部分。</p>
    <button type="button" class="button-quiet mt-5" @click="check">重新確認連結</button>
  </template>

  <!-- The address travels in the history entry, not in the URL. -->
  <p v-if="phase !== 'checking'" class="mt-10 text-sm">
    <RouterLink :to="{ path: '/report', state: { address } }" class="underline">檢舉這項內容</RouterLink>
  </p>
</template>
