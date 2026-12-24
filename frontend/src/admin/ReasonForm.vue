<script setup lang="ts">
import { ref } from 'vue'
import { adminError } from './text'

const props = defineProps<{ title: string, confirm: string, action: (reason: string) => Promise<unknown> }>()
const emit = defineEmits<{ done: [], cancel: [] }>()
const reason = ref('')
const error = ref('')
const busy = ref(false)

async function submit() {
  busy.value = true
  error.value = ''
  try {
    await props.action(reason.value)
    emit('done')
  } catch (cause) {
    error.value = adminError(cause)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <form class="mt-4 border-t border-line pt-4" @submit.prevent="submit">
    <p class="font-medium">{{ title }}</p>
    <slot />
    <label class="mt-3 block">理由（會寫入稽核紀錄）
      <input v-model.trim="reason" required maxlength="500" class="field" />
    </label>
    <p v-if="error" role="alert" class="mt-2 text-danger">{{ error }}</p>
    <div class="mt-3 flex gap-3">
      <button type="submit" class="button" :disabled="busy || !reason">{{ confirm }}</button>
      <button type="button" class="button-quiet" :disabled="busy" @click="emit('cancel')">取消</button>
    </div>
  </form>
</template>
