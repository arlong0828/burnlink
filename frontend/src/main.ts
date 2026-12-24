import { createApp } from 'vue'
import { createRouter, createWebHistory } from 'vue-router'
import './style.css'
import App from './App.vue'
import ManagePage from './ManagePage.vue'
import UploadPage from './UploadPage.vue'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/', component: UploadPage },
    { path: '/manage', component: ManagePage },
    { path: '/:path(.*)*', redirect: '/' },
  ],
})

createApp(App).use(router).mount('#app')
