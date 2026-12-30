<script setup lang="ts">
import { ref } from 'vue'
import * as api from './api'
import LinkForm from './LinkForm.vue'
import VisitList from './VisitList.vue'
import { linkStatusText } from './messages'

const props = defineProps<{ media: api.Media, busy: boolean, run: (action: () => Promise<void>) => Promise<void> }>()
const emit = defineEmits<{ changed: [], copied: [succeeded: boolean] }>()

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
  await navigator.clipboard.writeText(link.share_url).then(() => {
    copied.value = link.link_id
    emit('copied', true)
  }, () => emit('copied', false))
}
</script>

<template>
  <section aria-label="分享連結">
    <ul>
      <li v-for="link in media.links" :key="link.link_id" class="border-b border-line py-4" data-testid="link">
        <code v-if="open(link)" data-testid="share-url" class="block font-sans text-2xl font-semibold break-all select-all">{{ link.share_url.replace(/^https?:\/\//, '') }}</code>
        <button v-if="open(link)" type="button" class="button my-3 w-full" @click="copy(link)">{{ copied === link.link_id ? '已複製' : '複製連結' }}</button>
        <p class="text-sm text-muted">
          {{ [linkStatusText[link.status], `已觀看 ${link.view_count}${link.max_views ? `/${link.max_views}` : ''} 次`, link.burn_after_seconds ? `${link.burn_after_seconds} 秒焚毀` : '', link.has_password ? '有密碼' : ''].filter(Boolean).join('，') }}
        </p>
        <VisitList :visits="link.visits ?? []" />
        <template v-if="open(link)">
          <LinkForm v-if="editing === link.link_id" class="mt-3" :link="link" :busy="busy" @change="change(link, $event)" @cancel="editing = ''" />
          <div v-else-if="revoking === link.link_id" class="mt-3">
            <p>確定停用？無法恢復。</p>
            <div class="mt-3 flex gap-6">
              <button type="button" class="button bg-danger hover:bg-danger" :disabled="busy" @click="revoke(link)">停用連結</button>
              <button type="button" class="button-quiet" @click="revoking = ''">取消</button>
            </div>
          </div>
          <div v-else class="flex gap-6">
            <button v-if="editable(link)" type="button" class="button-quiet" @click="editing = link.link_id">修改</button>
            <button type="button" class="button-quiet text-danger" @click="revoking = link.link_id">停用</button>
          </div>
        </template>
      </li>
    </ul>
    <LinkForm v-if="creating" class="mt-4" :busy="busy" @create="create" @cancel="creating = false" />
    <button v-else type="button" class="button-quiet mt-3" @click="creating = true">新增連結</button>
  </section>
</template>
