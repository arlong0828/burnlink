<script setup lang="ts" generic="T">
import { onMounted, ref, shallowRef } from 'vue'
import { list } from './api'
import { adminError } from './text'

const props = defineProps<{
  path: 'media' | 'reports' | 'legal-holds' | 'security-events'
  filters?: Record<string, string | undefined>
  empty: string
}>()
const items = shallowRef<T[]>([])
const cursor = ref<number | null>(null)
const error = ref('')
const loading = ref(false)

async function load(more: boolean) {
  loading.value = true
  error.value = ''
  try {
    const page = await list<T>(props.path, { ...props.filters, cursor: more ? cursor.value ?? undefined : undefined })
    items.value = more ? [...items.value, ...page.items] : page.items
    cursor.value = page.next_cursor
  } catch (cause) {
    error.value = adminError(cause)
  } finally {
    loading.value = false
  }
}
const reload = () => load(false)
defineExpose({ reload })
onMounted(reload)
</script>

<template>
  <div class="mt-6" :aria-busy="loading">
    <p v-if="error" role="alert" class="text-danger">{{ error }}</p>
    <p v-else-if="!loading && !items.length" class="text-muted">{{ empty }}</p>
    <ul class="space-y-4"><li v-for="(item, index) in items" :key="index" class="panel"><slot :item="item" /></li></ul>
    <div class="mt-4 flex gap-3">
      <button type="button" class="button-quiet" :disabled="loading" @click="reload">重新整理</button>
      <button v-if="cursor" type="button" class="button-quiet" :disabled="loading" @click="load(true)">載入更多</button>
    </div>
  </div>
</template>
