<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'
import { useRoute } from 'vue-router'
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
const total = ref(1)
// Seconds of a countdown that starts when the content is visible, or 0.
const pending = ref(0)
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

const route = useRoute()
const address = computed(() => location.origin + route.path)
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
  pending.value = current.burn_pending_seconds ?? 0
  total.value = pending.value * 1000 || Math.max(1, deadline - performance.now())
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

/** The local countdown begins at once; the server follows as soon as it hears about it. */
async function visible() {
  loading.value = false
  if (!pending.value || hidden.value) return
  deadline = Math.min(deadline, performance.now() + pending.value * 1000)
  pending.value = 0
  for (let round = 0; round < 3 && phase.value === 'viewing'; round += 1) {
    try {
      return void await api.startCountdown(props.code)
    } catch (cause) {
      if (code(cause) === 'session_ended') return end()
    }
  }
}

function tick() {
  const now = performance.now()
  if (deadline <= now) return end()
  remaining.value = pending.value * 1000 || deadline - now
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
    // Never later than before: the server may not know yet that the countdown started.
    deadline = Math.min(deadline, endsAt(await api.viewSession(props.code), requested))
    hidden.value = false
    if (!loading.value) visible()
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
  <div v-if="phase === 'checking'" role="status" class="m-auto text-muted">載入中</div>

  <div v-else-if="phase === 'unavailable'" class="m-auto text-center">
    <h1 class="text-2xl font-semibold">連結無法使用</h1>
    <p v-if="error" role="alert" class="mt-2">{{ error }}</p>
    <button type="button" class="button-quiet mt-4 text-muted" @click="check">再試一次</button>
  </div>

  <section v-else-if="phase === 'prompt'" class="m-auto text-center">
    <h1 class="sr-only">有人與你分享了內容</h1>
    <button type="button" class="button min-h-16 px-12 text-xl" :disabled="busy" @click="open">開始觀看</button>
    <p class="mt-5 text-muted">可能只能看一次</p>
    <p v-if="error" role="alert" class="mt-3 text-danger">{{ error }}</p>
  </section>

  <form v-else-if="phase === 'password'" class="m-auto w-full max-w-xs text-center" @submit.prevent="submitPassword">
    <h1 class="sr-only">需要密碼</h1>
    <input v-model="password" type="password" required autocomplete="off" aria-label="觀看密碼" placeholder="密碼" class="field text-center text-xl" />
    <p v-if="error" role="alert" class="mt-3 text-danger">{{ error }}</p>
    <button type="submit" class="button mt-6 w-full" :disabled="busy || !password">開始觀看</button>
  </form>

  <section v-else-if="phase === 'viewing' && view" aria-label="觀看內容" class="my-auto">
    <p role="timer" data-testid="remaining" class="mb-2 text-right tabular-nums">{{ formatRemaining(remaining) }}</p>
    <div class="fuse" aria-hidden="true"><div :style="{ transform: `scaleX(${Math.max(0, remaining / total)})` }"></div></div>
    <p v-if="error" role="alert" class="mt-2 text-danger">{{ error }}</p>
    <div class="relative min-h-40 overflow-hidden bg-ink select-none" data-testid="stage" @contextmenu.prevent @dragstart.prevent>
      <p v-if="loading && view.kind === 'image'" class="absolute inset-0 grid place-content-center text-white">載入中</p>
      <div :class="{ invisible: hidden || (loading && pending && view.kind === 'image') }">
        <img v-if="view.kind === 'image'" :key="attempt" :src="src" :width="view.width ?? undefined" :height="view.height ?? undefined" alt="分享的圖片" draggable="false" class="mx-auto h-auto max-h-[75svh] w-auto max-w-full" @load="visible" @error="broken" />
        <video v-else ref="video" :key="attempt" :src="src" :width="view.width ?? undefined" :height="view.height ?? undefined" preload="none" :autoplay="pending > 0" controls playsinline disablepictureinpicture disableremoteplayback controlslist="nodownload noremoteplayback" class="mx-auto h-auto max-h-[75svh] w-auto max-w-full" @playing="visible" @error="broken"></video>
        <p aria-hidden="true" data-testid="watermark" class="pointer-events-none absolute text-sm text-white/70 [text-shadow:0_0_3px_black]" :style="{ left: `${mark.x}%`, top: `${mark.y}%` }">
          SecureLink {{ view.viewer_alias }} {{ serverTime }}
        </p>
      </div>
      <p v-if="hidden" class="absolute inset-0 grid place-content-center text-white">已遮蔽</p>
    </div>
    <a v-if="view.download_assistance" :href="`${src}&download=1`" download class="button mt-4 w-full">下載</a>
  </section>

  <div v-else role="status" class="m-auto text-center">
    <h1 class="text-2xl font-semibold">觀看已結束</h1>
    <p class="mt-2 text-muted">已保存或截圖的內容無法收回</p>
    <button type="button" class="button-quiet mt-4 text-muted" @click="check">再試一次</button>
  </div>

  <!-- The address travels in the history entry, not in the URL. -->
  <p v-if="phase !== 'checking'" class="mt-10 text-center text-sm text-muted">
    <RouterLink :to="{ path: '/report', state: { address } }" class="underline-offset-4 hover:underline">檢舉</RouterLink>
  </p>
</template>
