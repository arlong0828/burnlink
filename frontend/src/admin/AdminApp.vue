<script setup lang="ts">
import { computed, onMounted, ref, useTemplateRef } from 'vue'
import { ApiError } from '../api'
import { formatTime } from '../messages'
import AdminList from './AdminList.vue'
import * as api from './api'
import HoldCard from './HoldCard.vue'
import MediaCard from './MediaCard.vue'
import ReportCard from './ReportCard.vue'
import { adminError, label } from './text'

const session = ref<api.AdminSession>()
const loaded = ref(false)
const error = ref('')
const tab = ref<'reports' | 'media' | 'holds' | 'events'>('reports')
const reportStatus = ref('new')
const mediaStatus = ref('review')
const mediaId = ref('')
const current = useTemplateRef<{ reload: () => void }>('current')

const administrator = computed(() => session.value?.role === 'administrator')
const tabs = computed(() => [
  ['reports', '檢舉'] as const, ['media', '內容'] as const,
  ...(administrator.value ? [['holds', '法律保全'] as const, ['events', '安全事件'] as const] : []),
])
const mediaFilters = computed(() => mediaId.value ? { media_id: mediaId.value } : { status: mediaStatus.value || undefined })

onMounted(async () => {
  const result = new URLSearchParams(location.search).get('login')
  if (result) history.replaceState(null, '', '/')
  if (result === 'refused') error.value = '登入未通過。請確認帳號已授權，並使用多因素驗證。'
  if (result === 'unavailable') error.value = '登入服務暫時無法使用，請稍後再試。'
  try {
    session.value = await api.loadSession()
  } catch (cause) {
    if (!(cause instanceof ApiError && cause.code === 'unauthenticated')) error.value = adminError(cause)
  }
  loaded.value = true
})

async function login() {
  error.value = ''
  try {
    location.assign(await api.startLogin())
  } catch (cause) {
    error.value = adminError(cause)
  }
}
async function leave() {
  try {
    await api.logout()
    session.value = undefined
  } catch {
    error.value = '登出失敗，請再試一次。'
  }
}
function openMedia(id: string) {
  mediaId.value = id
  tab.value = 'media'
}
</script>

<template>
  <div class="mx-auto max-w-4xl px-5 pb-16">
    <header class="flex flex-wrap items-center justify-between gap-3 py-6">
      <h1 class="font-semibold text-brand">SecureLink 管理後台</h1>
      <p v-if="session" class="flex items-center gap-4">
        {{ administrator ? '管理員' : '審查員' }}
        <button type="button" class="cursor-pointer underline" @click="leave">登出</button>
      </p>
    </header>
    <main>
      <p v-if="error" role="alert" class="mb-4 text-danger">{{ error }}</p>
      <section v-if="loaded && !session" class="panel">
        <p>後台只開放給已授權的帳號，登入時需要多因素驗證。</p>
        <button type="button" class="button mt-4" @click="login">登入</button>
      </section>
      <template v-if="session">
        <nav aria-label="後台" class="flex flex-wrap gap-2">
          <button
            v-for="[key, name] in tabs" :key="key" type="button" class="button-quiet"
            :class="{ 'border-brand text-brand': tab === key }" :aria-current="tab === key ? 'page' : undefined"
            @click="tab = key"
          >{{ name }}</button>
        </nav>

        <template v-if="tab === 'reports'">
          <label class="mt-6 block max-w-xs">狀態
            <select v-model="reportStatus" class="field">
              <option v-for="status in ['new', 'triaged', 'actioned', 'dismissed']" :key="status" :value="status">{{ label(status) }}</option>
            </select>
          </label>
          <AdminList :key="reportStatus" ref="current" path="reports" :filters="{ status: reportStatus }" empty="沒有這個狀態的檢舉。">
            <template #default="{ item }">
              <ReportCard :key="(item as api.ReportItem).report_id" :report="item as api.ReportItem" @changed="current?.reload()" @media="openMedia" />
            </template>
          </AdminList>
        </template>

        <template v-else-if="tab === 'media'">
          <p v-if="mediaId" class="mt-6">只顯示檢舉的內容。<button type="button" class="cursor-pointer underline" @click="mediaId = ''">顯示全部</button></p>
          <label v-else class="mt-6 block max-w-xs">狀態
            <select v-model="mediaStatus" class="field">
              <option value="">全部</option>
              <option v-for="status in ['review', 'ready', 'processing', 'pending', 'rejected']" :key="status" :value="status">{{ label(status) }}</option>
            </select>
          </label>
          <AdminList :key="mediaId + mediaStatus" ref="current" path="media" :filters="mediaFilters" empty="沒有符合的內容。">
            <template #default="{ item }">
              <MediaCard :key="(item as api.MediaItem).media_id" :media="item as api.MediaItem" :administrator="administrator" @changed="current?.reload()" />
            </template>
          </AdminList>
        </template>

        <AdminList v-else-if="tab === 'holds'" key="holds" ref="current" path="legal-holds" empty="目前沒有法律保全。">
          <template #default="{ item }">
            <HoldCard :key="(item as api.HoldItem).hold_id" :hold="item as api.HoldItem" @changed="current?.reload()" />
          </template>
        </AdminList>

        <AdminList v-else key="events" path="security-events" empty="沒有安全事件。">
          <template #default="{ item }">
            <p class="font-medium">{{ label((item as api.EventItem).event_type) }} · {{ label((item as api.EventItem).severity) }}</p>
            <p class="text-sm text-muted">{{ formatTime((item as api.EventItem).created_at) }}</p>
            <code class="mt-2 block text-sm break-all">{{ JSON.stringify((item as api.EventItem).details) }}</code>
          </template>
        </AdminList>
      </template>
    </main>
  </div>
</template>
