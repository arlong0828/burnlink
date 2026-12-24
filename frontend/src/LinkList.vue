<script setup lang="ts">
import { ref } from 'vue'
import * as api from './api'
import LinkForm from './LinkForm.vue'
import { formatTime, linkStatusText } from './messages'

const props = defineProps<{ media: api.Media, busy: boolean, run: (action: () => Promise<void>) => Promise<void> }>()
const emit = defineEmits<{ changed: [] }>()

const creating = ref(false)
const editing = ref('')
const revoking = ref('')
const copied = ref('')
// Kept until a link was created, so a lost response cannot create a second one.
let idempotencyKey = crypto.randomUUID()

const open = (link: api.ShareLink) => link.status === 'ready' || link.status === 'viewing'
const editable = (link: api.ShareLink) =>
  open(link) && (link.max_views === null || link.view_count < link.max_views)

const create = (settings: api.NewLink) => props.run(async () => {
  try {
    await api.createLink(props.media.media_id, settings, idempotencyKey)
  } catch (error) {
    // The earlier request did succeed, but the form was changed since then.
    if (error instanceof api.ApiError && error.code === 'idempotency_mismatch') {
      idempotencyKey = crypto.randomUUID()
      emit('changed')
    }
    throw error
  }
  idempotencyKey = crypto.randomUUID()
  creating.value = false
  emit('changed')
})
const change = (link: api.ShareLink, settings: api.LinkChange) => props.run(async () => {
  try {
    await api.changeLink(link, settings)
    editing.value = ''
  } finally {
    emit('changed')
  }
})
const revoke = (link: api.ShareLink) => props.run(async () => {
  await api.revokeLink(link)
  revoking.value = ''
  emit('changed')
})
async function copy(link: api.ShareLink) {
  await navigator.clipboard.writeText(link.share_url).then(() => { copied.value = link.link_id }, () => undefined)
}
</script>

<template>
  <section class="panel mt-6" aria-labelledby="links-title">
    <h2 id="links-title" class="text-xl font-semibold">分享連結</h2>
    <p v-if="media.status !== 'ready'" class="mt-2 text-muted">可以先建立連結，但內容通過檢查前沒有人能觀看。</p>
    <ul class="mt-4 divide-y divide-line">
      <li v-for="link in media.links" :key="link.link_id" class="py-5" data-testid="link">
        <p class="font-medium">
          {{ linkStatusText[link.status] }} · 已觀看 {{ link.view_count }}{{ link.max_views ? ` / ${link.max_views}` : '' }} 次
        </p>
        <p class="text-sm text-muted">
          {{ [link.burn_after_seconds ? `閱後即焚 ${link.burn_after_seconds} 秒` : '', link.has_password ? '需要密碼' : '', `期限 ${formatTime(link.expires_at)}`].filter(Boolean).join(' · ') }}
        </p>
        <template v-if="open(link)">
          <code class="mt-2 block rounded-lg bg-paper p-3 text-sm break-all select-all">{{ link.share_url }}</code>
          <LinkForm v-if="editing === link.link_id" class="mt-4" :link="link" :busy="busy" @change="change(link, $event)" @cancel="editing = ''" />
          <div v-else-if="revoking === link.link_id" class="mt-3">
            <p class="font-medium">確定停用這個連結？停用後無法恢復，正在觀看的人會立即中斷。</p>
            <div class="mt-3 flex flex-wrap gap-3">
              <button type="button" class="button bg-danger hover:bg-danger" :disabled="busy" @click="revoke(link)">停用連結</button>
              <button type="button" class="button-quiet" @click="revoking = ''">保留</button>
            </div>
          </div>
          <div v-else class="mt-3 flex flex-wrap gap-3">
            <button type="button" class="button-quiet" @click="copy(link)">{{ copied === link.link_id ? '已複製' : '複製連結' }}</button>
            <button v-if="editable(link)" type="button" class="button-quiet" @click="editing = link.link_id">修改</button>
            <button type="button" class="button-quiet text-danger" @click="revoking = link.link_id">停用</button>
          </div>
        </template>
      </li>
    </ul>
    <LinkForm v-if="creating" class="mt-4 border-t border-line pt-5" :busy="busy" @create="create" @cancel="creating = false" />
    <button v-else type="button" class="button mt-4" @click="creating = true">新增連結</button>
    <p class="mt-4 text-sm text-muted">最後一個連結用完或到期後，內容會自動刪除。自行停用連結則不會刪除內容。</p>
  </section>
</template>
