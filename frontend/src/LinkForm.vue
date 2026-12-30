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
  <form @submit.prevent="submit">
    <LinkFields ref="fields" :link="link" with-expiry />
    <p v-if="link" class="mt-3 text-sm text-muted">儲存會中斷正在觀看的人</p>
    <div class="mt-4 flex gap-6">
      <button type="submit" class="button" :disabled="busy">{{ link ? '儲存變更' : '建立連結' }}</button>
      <button type="button" class="button-quiet" @click="emit('cancel')">取消</button>
    </div>
  </form>
</template>
