<script setup lang="ts">
import { useTemplateRef } from 'vue'
import type { LinkChange, NewLink, ShareLink } from './api'
import LinkFields from './LinkFields.vue'

const props = defineProps<{ link?: ShareLink, busy: boolean }>()
const emit = defineEmits<{ create: [NewLink], change: [LinkChange], cancel: [] }>()
const fields = useTemplateRef('fields')

function submit() {
  if (!fields.value) return
  if (props.link) emit('change', fields.value.change())
  else emit('create', fields.value.create())
  fields.value.clearPassword()
}
</script>

<template>
  <form class="space-y-4" @submit.prevent="submit">
    <LinkFields ref="fields" :link="link" with-expiry />
    <p v-if="link" class="text-sm text-muted">儲存後，正在觀看的人會立即中斷。</p>
    <div class="flex flex-wrap gap-3">
      <button type="submit" class="button" :disabled="busy">{{ link ? '儲存變更' : '建立連結' }}</button>
      <button type="button" class="button-quiet" @click="emit('cancel')">取消</button>
    </div>
  </form>
</template>
