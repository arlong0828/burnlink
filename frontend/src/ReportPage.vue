<script setup lang="ts">
import { ref } from 'vue'
import { reportShare } from './api'
import { errorMessage } from './messages'
import { shareCode } from './share-code'

const categories = [
  ['nonconsensual', '未經同意的私密影像'], ['child_safety', '兒少安全'], ['illegal', '違法內容'],
  ['malware', '惡意程式'], ['copyright', '侵害著作權'], ['other', '其他'],
]
// Filled in when the visitor comes from a viewer page.
const address = ref(typeof history.state?.address === 'string' ? history.state.address : '')
const category = ref('')
const description = ref('')
const receipt = ref('')
const error = ref('')
const busy = ref(false)

async function submit() {
  const code = shareCode(address.value)
  if (!code) {
    error.value = '請貼上完整的分享網址。'
    return
  }
  busy.value = true
  error.value = ''
  try {
    receipt.value = (await reportShare(code, category.value, description.value)).receipt
    description.value = ''
  } catch (cause) {
    error.value = errorMessage(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <h1 class="text-3xl font-semibold sm:text-4xl">檢舉內容</h1>
  <p class="mt-4 text-muted">不需要登入。請用文字說明，不要重傳私密影像。</p>
  <section v-if="receipt" class="panel mt-8" role="status">
    <h2 class="text-xl font-semibold">已收到檢舉</h2>
    <p class="mt-2">收件編號：<code class="break-all select-all">{{ receipt }}</code></p>
    <p class="mt-2 text-muted">為保護隱私，這裡不會顯示分享是否存在或處理結果。</p>
  </section>
  <form v-else class="panel mt-8 space-y-6" @submit.prevent="submit">
    <label class="block font-medium">分享網址
      <input v-model="address" required autocomplete="off" spellcheck="false" class="field" />
    </label>
    <label class="block font-medium">類別
      <select v-model="category" required class="field">
        <option value="" disabled>請選擇</option>
        <option v-for="[value, name] in categories" :key="value" :value="value">{{ name }}</option>
      </select>
    </label>
    <label class="block font-medium">說明
      <textarea v-model="description" required maxlength="2000" rows="5" class="field"></textarea>
    </label>
    <p v-if="error" role="alert" class="text-danger">{{ error }}</p>
    <button type="submit" class="button" :disabled="busy">送出檢舉</button>
  </form>
</template>
