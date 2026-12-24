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

const props = defineProps<{ siteKey: string }>()
const token = defineModel<string>({ required: true })
const box = useTemplateRef('box')
const failed = ref(false)
let widget: string | undefined
let unmounted = false

function load(): Promise<Turnstile> {
  return new Promise((resolve, reject) => {
    if (window.turnstile) return resolve(window.turnstile)
    const script = document.createElement('script')
    script.src = 'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit'
    script.onload = () => window.turnstile ? resolve(window.turnstile) : reject(new Error('turnstile'))
    script.onerror = () => { script.remove(); reject(new Error('turnstile')) }
    document.head.append(script)
  })
}

async function render() {
  failed.value = false
  try {
    const turnstile = await load()
    if (unmounted || !box.value) return
    widget = turnstile.render(box.value, {
      sitekey: props.siteKey,
      action: 'upload',
      size: 'flexible',
      language: 'zh-TW',
      callback: (value: string) => { token.value = value },
      'expired-callback': () => { token.value = '' },
      'error-callback': () => { token.value = ''; failed.value = true },
    })
  } catch {
    failed.value = true
  }
}

/** Tokens work once, so every attempt needs a new one. */
function reset() {
  token.value = ''
  if (widget) window.turnstile?.reset(widget)
}
defineExpose({ reset })
onMounted(render)
onBeforeUnmount(() => {
  unmounted = true
  if (widget) window.turnstile?.remove(widget)
})
</script>

<template>
  <div>
    <div ref="box" class="min-h-16"></div>
    <p v-if="failed" role="alert" class="text-danger">
      人機驗證載入失敗，請確認沒有封鎖 Cloudflare。
      <button v-if="!widget" type="button" class="cursor-pointer underline" @click="render">重新載入</button>
    </p>
  </div>
</template>
