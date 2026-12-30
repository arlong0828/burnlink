<script setup lang="ts">
const appName = import.meta.env.VITE_APP_NAME || 'SecureLink'
</script>

<template>
  <div class="mx-auto flex min-h-svh max-w-md flex-col px-6">
    <header class="flex items-center justify-between py-6">
      <RouterLink to="/" class="font-semibold">{{ appName }}</RouterLink>
      <RouterLink to="/manage" class="text-muted hover:text-ink" active-class="text-ink">管理</RouterLink>
    </header>
    <main class="flex flex-1 flex-col pt-6 pb-20"><RouterView /></main>
    <!-- A new tab keeps a half-filled form or a running view. -->
    <footer class="pb-6 text-center text-sm text-muted"><a href="/terms" target="_blank" class="underline-offset-4 hover:underline">使用須知</a></footer>
  </div>
</template>
