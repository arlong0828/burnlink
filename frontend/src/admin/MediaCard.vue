<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { formatBytes, formatTime } from '../messages'
import * as api from './api'
import ReasonForm from './ReasonForm.vue'
import { adminError, mediaState } from './text'

const props = defineProps<{ media: api.MediaItem, administrator: boolean }>()
const emit = defineEmits<{ changed: [] }>()
const mode = ref<'approve' | 'reject' | 'takedown' | 'hold'>()
const image = ref('')
const error = ref('')
const hold = ref({ case_id: '', authority_reference: '', legal_basis: '', scope: '', review_in_days: 30, retain_days: 90 })

const live = computed(() => props.media.deletion_status === 'active')
const allowed = computed(() => props.administrator || !props.media.restricted)
const canHold = computed(() => props.administrator && ['active', 'delete_pending'].includes(props.media.deletion_status))
const texts = {
  approve: ['核准後內容會公開。', '核准公開'],
  reject: ['拒絕後內容不會公開。', '拒絕'],
  takedown: ['下架會立即停止所有存取，之後刪除檔案，無法復原。需要保全時請先建立保全。', '下架'],
  hold: ['保全會立即停止所有存取並保留檔案。解除後不會恢復公開，檔案會接著刪除。', '建立保全'],
} as const

function run(reason: string): Promise<unknown> {
  if (mode.value === 'hold') return api.createHold(props.media, { ...hold.value, reason })
  if (mode.value === 'takedown') return api.takeDown(props.media, reason)
  return api.reviewMedia(props.media, mode.value === 'approve' ? 'approve' : 'reject', reason)
}
function done() {
  mode.value = undefined
  emit('changed')
}
async function load() {
  error.value = ''
  try {
    image.value = URL.createObjectURL(await api.preview(props.media.media_id))
  } catch (cause) {
    error.value = adminError(cause)
  }
}
onBeforeUnmount(() => URL.revokeObjectURL(image.value))
</script>

<template>
  <div class="flex flex-wrap items-baseline justify-between gap-2">
    <h2 class="font-semibold">{{ media.kind === 'image' ? '圖片' : '影片' }} · {{ mediaState(media) }}</h2>
    <span class="text-sm text-muted">{{ formatBytes(media.bytes) }}</span>
  </div>
  <p class="mt-1 font-mono text-sm break-all text-muted">{{ media.media_id }}</p>
  <p class="mt-1 text-sm text-muted">上傳 {{ formatTime(media.created_at) }}，到期 {{ formatTime(media.expires_at) }}</p>
  <p v-if="media.open_reports" class="mt-2">未結檢舉 {{ media.open_reports }} 件</p>
  <p v-if="media.held" class="mt-2 font-medium">法律保全中</p>
  <p v-if="!allowed" class="mt-2">這項內容限管理員處理。</p>

  <img v-if="image" :src="image" alt="安全處理後的縮圖" class="mt-4 max-h-80 rounded-lg" />
  <p v-if="error" role="alert" class="mt-2 text-danger">{{ error }}</p>

  <ReasonForm v-if="mode" :key="mode" :title="texts[mode][0]" :confirm="texts[mode][1]" :action="run" @done="done" @cancel="mode = undefined">
    <div v-if="mode === 'hold'" class="mt-3 grid gap-3 sm:grid-cols-2">
      <label>案號<input v-model.trim="hold.case_id" required maxlength="128" class="field" /></label>
      <label>機關文號<input v-model.trim="hold.authority_reference" required maxlength="255" class="field" /></label>
      <label>法律依據<input v-model.trim="hold.legal_basis" required maxlength="500" class="field" /></label>
      <label>保全範圍<input v-model.trim="hold.scope" required maxlength="500" class="field" /></label>
      <label>幾天後覆核<input v-model.number="hold.review_in_days" type="number" min="1" :max="hold.retain_days" required class="field" /></label>
      <label>保全天數<input v-model.number="hold.retain_days" type="number" min="1" max="3650" required class="field" /></label>
    </div>
  </ReasonForm>
  <div v-else class="mt-4 flex flex-wrap gap-3">
    <button v-if="media.has_preview && allowed && !image" type="button" class="button-quiet" @click="load">檢視縮圖</button>
    <template v-if="live && media.status === 'review' && allowed">
      <button type="button" class="button-quiet" :disabled="!media.has_preview" @click="mode = 'approve'">核准</button>
      <button type="button" class="button-quiet" @click="mode = 'reject'">拒絕</button>
    </template>
    <button v-if="live && administrator" type="button" class="button-quiet text-danger" @click="mode = 'takedown'">下架</button>
    <button v-if="canHold" type="button" class="button-quiet" @click="mode = 'hold'">法律保全</button>
  </div>
</template>
