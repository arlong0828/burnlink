<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, useTemplateRef } from 'vue'

interface Turnstile {
  render(element: HTMLElement, options: Record<string, unknown>): string
  reset(id: string): void
  remove(id: string): void
}
declare global {
  interface Window { turnstile?: Turnstile }
}

/** How long the check may show nothing before the page offers to load it again. */
const PATIENCE = 12_000
// Not `turnstile`: browsers offer elements as window.<id>, which would look like the loaded script.
const SCRIPT = 'turnstile-script'

const props = defineProps<{ siteKey: string }>()
const token = defineModel<string>({ required: true })
const box = useTemplateRef('box')
const phase = ref<'loading' | 'shown' | 'failed'>('loading')
let widget: string | undefined
let timer: ReturnType<typeof setTimeout> | undefined
// Answers of an earlier attempt are ignored.
let round = 0

function load(): Promise<Turnstile> {
  return new Promise((resolve, reject) => {
    if (window.turnstile) return resolve(window.turnstile)
    // An unfinished script is replaced, because it may hang forever.
    document.getElementById(SCRIPT)?.remove()
    const script = document.createElement('script')
    script.id = SCRIPT
    // Browsers join a request for the same address that still hangs, so each attempt has its own.
    script.src = `https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&attempt=${round}`
    script.onload = () => window.turnstile ? resolve(window.turnstile) : reject(new Error('turnstile'))
    script.onerror = () => reject(new Error('turnstile'))
    document.head.append(script)
  })
}

function drop() {
  round += 1
  clearTimeout(timer)
  if (widget) window.turnstile?.remove(widget)
  widget = undefined
}
function settle(next: 'shown' | 'failed') {
  clearTimeout(timer)
  phase.value = next
}

async function render() {
  drop()
  const current = round
  token.value = ''
  phase.value = 'loading'
  timer = setTimeout(() => settle('failed'), PATIENCE)
  try {
    const turnstile = await load()
    if (current !== round || !box.value) return
    widget = turnstile.render(box.value, {
      sitekey: props.siteKey,
      action: 'upload',
      size: 'flexible',
      language: 'zh-tw',
      callback: (value: string) => { token.value = value; settle('shown') },
      'before-interactive-callback': () => settle('shown'),
      'expired-callback': () => { token.value = '' },
      'error-callback': () => { token.value = ''; settle('failed') },
    })
  } catch {
    if (current === round) settle('failed')
  }
}

/** Tokens work once, so every attempt needs a new one. */
function reset() {
  token.value = ''
  if (widget && phase.value === 'shown') window.turnstile?.reset(widget)
  else render()
}
defineExpose({ reset })
onMounted(render)
onBeforeUnmount(drop)
</script>

<template>
  <div>
    <div class="relative min-h-16">
      <p v-if="phase === 'loading'" role="status" class="absolute inset-0 grid place-content-center text-sm text-muted">人機驗證載入中</p>
      <div ref="box" class="relative"></div>
    </div>
    <p v-if="phase === 'failed'" role="alert" class="text-danger">
      人機驗證沒有載入，請確認沒有封鎖 Cloudflare。
      <button type="button" class="cursor-pointer underline" @click="render">重新載入</button>
    </p>
  </div>
</template>
