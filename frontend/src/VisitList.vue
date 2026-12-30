<script setup lang="ts">
import type { Visit } from './api'
import { formatTime, placeName } from './messages'

defineProps<{ visits: Visit[] }>()
</script>

<template>
  <ul v-if="visits.length" class="mt-2 text-sm" aria-label="觀看紀錄">
    <li v-for="(visit, index) in visits" :key="index" class="flex justify-between gap-4 py-1" data-testid="visit">
      <span>{{ placeName(visit.country, visit.city) }}，{{ visit.device }}</span>
      <time :datetime="visit.opened_at" class="shrink-0 text-muted">{{ formatTime(visit.opened_at) }}</time>
    </li>
  </ul>
</template>
