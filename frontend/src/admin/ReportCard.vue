<script setup lang="ts">
import { ref } from 'vue'
import { formatTime } from '../messages'
import * as api from './api'
import ReasonForm from './ReasonForm.vue'
import { label, urgent } from './text'

const props = defineProps<{ report: api.ReportItem }>()
const emit = defineEmits<{ changed: [], media: [id: string] }>()
const target = ref<'triaged' | 'actioned' | 'dismissed'>()
const titles = { triaged: '開始處理這筆檢舉', actioned: '檢舉成立，且已完成處置', dismissed: '檢舉不成立' }

const run = (reason: string) => api.updateReport(props.report, target.value ?? 'triaged', reason)
function done() {
  target.value = undefined
  emit('changed')
}
</script>

<template>
  <div class="flex flex-wrap items-baseline justify-between gap-2">
    <h2 class="font-semibold" :class="{ 'text-danger': urgent(report.category) }">
      {{ label(report.category) }}<span v-if="urgent(report.category)">（優先處理）</span>
    </h2>
    <span>{{ label(report.status) }}</span>
  </div>
  <p class="mt-1 text-sm text-muted">{{ formatTime(report.created_at) }}</p>
  <p class="mt-3 break-words whitespace-pre-wrap">{{ report.description }}</p>
  <ReasonForm v-if="target" :key="target" :title="titles[target]" confirm="確認" :action="run" @done="done" @cancel="target = undefined" />
  <div v-else class="mt-4 flex flex-wrap gap-3">
    <button v-if="report.media_id" type="button" class="button-quiet" @click="emit('media', report.media_id)">查看內容</button>
    <button v-if="report.status === 'new'" type="button" class="button-quiet" @click="target = 'triaged'">開始處理</button>
    <template v-if="report.status === 'triaged'">
      <button type="button" class="button-quiet" @click="target = 'actioned'">已處置</button>
      <button type="button" class="button-quiet" @click="target = 'dismissed'">不成立</button>
    </template>
  </div>
</template>
