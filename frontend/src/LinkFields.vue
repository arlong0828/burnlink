<script setup lang="ts">
import { ref } from 'vue'
import type { LinkChange, NewLink, ShareLink } from './api'

const props = defineProps<{ link?: ShareLink, withExpiry?: boolean }>()

const password = ref('')
const removePassword = ref(false)
const expiry = ref<number | null>(null)
const limit = ref<'none' | 'views' | number>(
  props.link?.burn_after_seconds ?? (props.link?.max_views ? 'views' : 'none'))
const views = ref(props.link?.max_views ?? 1)
const download = ref(props.link?.download_assistance ?? false)

function create(): NewLink {
  return {
    password: password.value || null,
    expires_in_seconds: expiry.value,
    max_views: limit.value === 'views' ? views.value : null,
    burn_after_seconds: typeof limit.value === 'number' ? limit.value : null,
    download_assistance: download.value,
  }
}
function change(): LinkChange {
  const settings: LinkChange = create()
  // An empty field keeps the current password.
  if (!password.value && !removePassword.value) delete settings.password
  return settings
}
function clearPassword() {
  password.value = ''
}
defineExpose({ create, change, clearPassword })
</script>

<template>
  <label class="row">
    <span>觀看</span>
    <select v-model="limit">
      <option value="none">不限次數</option>
      <option value="views">限制次數</option>
      <option v-for="seconds in [3, 5, 10, 15]" :key="seconds" :value="seconds">看一次，{{ seconds }} 秒後焚毀</option>
    </select>
  </label>
  <p v-if="typeof limit === 'number'" class="py-2 text-sm text-muted">無法收回對方已保存或截圖的內容</p>
  <label v-if="limit === 'views'" class="row">
    <span>最多次數</span>
    <input v-model.number="views" type="number" min="1" max="1000000" required />
  </label>
  <label v-if="withExpiry" class="row">
    <span>期限</span>
    <select v-model="expiry">
      <option :value="null">{{ link ? '不變更' : '與內容相同' }}</option>
      <option :value="3600">1 小時</option>
      <option :value="86400">1 天</option>
      <option :value="259200">3 天</option>
    </select>
  </label>
  <label class="row">
    <span>密碼</span>
    <input v-model="password" type="password" minlength="8" maxlength="128" :disabled="removePassword" autocomplete="new-password" :placeholder="link?.has_password ? '不變更' : '選填，至少 8 字'" />
  </label>
  <label v-if="link?.has_password" class="row">
    <span>移除密碼</span>
    <input v-model="removePassword" type="checkbox" class="size-5 accent-ink" @change="password = ''" />
  </label>
  <label class="row">
    <span>允許對方下載</span>
    <input v-model="download" type="checkbox" class="size-5 accent-ink" />
  </label>
</template>
