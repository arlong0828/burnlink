<script setup lang="ts">
import { ref } from 'vue'
import { formatTime } from '../messages'
import * as api from './api'
import ReasonForm from './ReasonForm.vue'
import { label } from './text'

const props = defineProps<{ hold: api.HoldItem }>()
const emit = defineEmits<{ changed: [] }>()
const releasing = ref(false)
const run = (reason: string) => api.releaseHold(props.hold, reason)
function done() {
  releasing.value = false
  emit('changed')
}
</script>

<template>
  <h2 class="font-semibold">{{ hold.case_id }} · {{ label(hold.status) }}</h2>
  <p class="mt-1 font-mono text-sm break-all text-muted">{{ hold.media_id }}</p>
  <dl class="mt-3 grid grid-cols-[auto_1fr] gap-x-6 gap-y-1">
    <dt class="text-muted">機關文號</dt><dd>{{ hold.authority_reference }}</dd>
    <dt class="text-muted">法律依據</dt><dd>{{ hold.legal_basis }}</dd>
    <dt class="text-muted">範圍</dt><dd>{{ hold.scope }}</dd>
    <dt class="text-muted">理由</dt><dd>{{ hold.reason }}</dd>
    <dt class="text-muted">覆核日</dt><dd>{{ formatTime(hold.review_at) }}</dd>
    <dt class="text-muted">保全至</dt><dd>{{ formatTime(hold.retain_until) }}</dd>
  </dl>
  <ReasonForm v-if="releasing" title="解除後不會恢復公開。沒有其他保全時，檔案會被刪除，無法復原。" confirm="解除保全" :action="run" @done="done" @cancel="releasing = false" />
  <button v-else-if="hold.status === 'active'" type="button" class="button-quiet mt-4" @click="releasing = true">解除保全</button>
</template>
