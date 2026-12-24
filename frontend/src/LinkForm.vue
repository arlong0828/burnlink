<script setup lang="ts">
import { ref } from 'vue'
import type { LinkChange, NewLink, ShareLink } from './api'

const props = defineProps<{ link?: ShareLink, busy: boolean }>()
const emit = defineEmits<{ create: [NewLink], change: [LinkChange], cancel: [] }>()

const passwordMode = ref<'keep' | 'none' | 'set'>(props.link?.has_password ? 'keep' : 'none')
const password = ref('')
const expiry = ref<number | null>(null)
const limit = ref<'none' | 'views' | number>(
  props.link?.burn_after_seconds ?? (props.link?.max_views ? 'views' : 'none'))
const views = ref(props.link?.max_views ?? 1)
const download = ref(props.link?.download_assistance ?? false)

function submit() {
  const settings: NewLink = {
    password: passwordMode.value === 'set' ? password.value : null,
    expires_in_seconds: expiry.value,
    max_views: limit.value === 'views' ? views.value : null,
    burn_after_seconds: typeof limit.value === 'number' ? limit.value : null,
    download_assistance: download.value,
  }
  password.value = ''
  if (!props.link) return emit('create', settings)
  const change: LinkChange = { ...settings }
  if (passwordMode.value === 'keep') delete change.password
  emit('change', change)
}
</script>

<template>
  <form class="space-y-4" @submit.prevent="submit">
    <label class="block font-medium">
      觀看限制
      <select v-model="limit" class="field">
        <option value="none">不限次數</option>
        <option value="views">限制次數</option>
        <option v-for="seconds in [3, 5, 10, 15]" :key="seconds" :value="seconds">閱後即焚：只能看一次，{{ seconds }} 秒後結束</option>
      </select>
    </label>
    <label v-if="limit === 'views'" class="block font-medium">
      最多觀看次數
      <input v-model.number="views" type="number" min="1" max="1000000" required class="field" />
    </label>
    <p v-if="typeof limit === 'number'" class="text-sm text-muted">
      從對方按下「開始觀看」起算，載入時間也算在內。只能停止之後的存取，無法收回對方已保存的內容。
    </p>
    <label class="block font-medium">
      觀看密碼
      <select v-model="passwordMode" class="field">
        <option v-if="link?.has_password" value="keep">維持目前的密碼</option>
        <option value="none">不需要密碼</option>
        <option value="set">設定{{ link?.has_password ? '新' : '' }}密碼</option>
      </select>
    </label>
    <label v-if="passwordMode === 'set'" class="block font-medium">
      密碼（8 到 128 個字元）
      <input v-model="password" type="password" minlength="8" maxlength="128" required autocomplete="new-password" class="field" />
    </label>
    <label class="block font-medium">
      連結期限
      <select v-model="expiry" class="field">
        <option :value="null">{{ link ? '不變更' : '與內容相同' }}</option>
        <option :value="3600">從現在起 1 小時</option>
        <option :value="86400">從現在起 1 天</option>
        <option :value="259200">從現在起 3 天</option>
      </select>
      <span class="mt-1 block text-sm font-normal text-muted">不會超過內容本身的到期時間。</span>
    </label>
    <label class="flex items-center gap-2">
      <input v-model="download" type="checkbox" class="size-5 accent-brand" /> 顯示下載按鈕
    </label>
    <p v-if="link" class="text-sm text-muted">儲存後，正在觀看的人會立即中斷。</p>
    <div class="flex flex-wrap gap-3">
      <button type="submit" class="button" :disabled="busy">{{ link ? '儲存變更' : '建立連結' }}</button>
      <button type="button" class="button-quiet" @click="emit('cancel')">取消</button>
    </div>
  </form>
</template>
