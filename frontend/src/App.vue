<script setup lang="ts">
const appName = import.meta.env.VITE_APP_NAME || 'SecureLink'
</script>

<template>
  <div class="mx-auto max-w-2xl px-5 pb-16">
    <header class="flex flex-wrap items-center justify-between gap-3 py-6">
      <RouterLink to="/" class="font-semibold text-brand">{{ appName }}</RouterLink>
      <nav aria-label="主要" class="flex gap-5">
        <RouterLink to="/" exact-active-class="underline underline-offset-4">上傳</RouterLink>
        <RouterLink to="/manage" exact-active-class="underline underline-offset-4">管理內容</RouterLink>
        <RouterLink to="/report" exact-active-class="underline underline-offset-4">檢舉</RouterLink>
      </nav>
    </header>
    <main class="pt-8"><RouterView /></main>
  </div>
</template>
