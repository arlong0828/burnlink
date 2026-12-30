import { createApp } from 'vue'
import { createRouter, createWebHistory } from 'vue-router'
import './style.css'
import App from './App.vue'
import ManagePage from './ManagePage.vue'
import ReportPage from './ReportPage.vue'
import TermsPage from './TermsPage.vue'
import UploadPage from './UploadPage.vue'
import ViewPage from './ViewPage.vue'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/', component: UploadPage },
    { path: '/manage', component: ManagePage },
    { path: '/s/:code', component: ViewPage, props: true },
    // The short form of the Cloudflare version. Fixed pages above and below win over it.
    { path: '/:code([1-9A-Za-z]{6})', component: ViewPage, props: true },
    { path: '/report', component: ReportPage },
    { path: '/terms', component: TermsPage },
    { path: '/:path(.*)*', redirect: '/' },
  ],
})

createApp(App).use(router).mount('#app')
