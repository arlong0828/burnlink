<script setup lang="ts">
import { onBeforeUnmount } from 'vue'

// The page's policy allows blob: but not data: addresses.
const props = defineProps<{ data: string, alt: string }>()
const url = URL.createObjectURL(new Blob([Uint8Array.from(atob(props.data), (part) => part.charCodeAt(0))], { type: 'image/jpeg' }))
onBeforeUnmount(() => URL.revokeObjectURL(url))
</script>

<template>
  <img :src="url" :alt="alt" />
</template>
