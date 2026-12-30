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
  <h1 class="text-2xl font-semibold">檢舉</h1>
  <section v-if="receipt" class="mt-6" role="status">
    <p>已收到檢舉</p>
    <p class="mt-1 text-sm text-muted">為保護隱私，不會顯示處理結果</p>
    <code class="mt-2 block font-sans text-sm break-all text-muted select-all">{{ receipt }}</code>
  </section>
  <form v-else class="mt-4" @submit.prevent="submit">
    <label class="row"><span>分享網址</span>
      <input v-model="address" required autocomplete="off" spellcheck="false" />
    </label>
    <label class="row"><span>類別</span>
      <select v-model="category" required>
        <option value="" disabled>請選擇</option>
        <option v-for="[value, name] in categories" :key="value" :value="value">{{ name }}</option>
      </select>
    </label>
    <textarea v-model="description" required maxlength="2000" rows="4" aria-label="說明" placeholder="說明（請勿附上私密影像）" class="field mt-3 placeholder:text-muted"></textarea>
    <p v-if="error" role="alert" class="mt-3 text-danger">{{ error }}</p>
    <button type="submit" class="button mt-6 w-full" :disabled="busy">送出檢舉</button>
  </form>
</template>
