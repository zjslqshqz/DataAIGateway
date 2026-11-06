import { createApp } from 'vue'
import { createPinia } from 'pinia'
import 'ant-design-vue/dist/reset.css'
import '@/styles/tokens.css'
import '@/styles/base.css'
import 'virtual:uno.css'
import App from './App.vue'
import router from './router'
import i18n from './locales'

const app = createApp(App)
app.use(createPinia())
app.use(router)
app.use(i18n)
// Keep the static boot splash from index.html until the first navigation
// (including the lazy /login chunk and the auth redirect) is resolved.
router.isReady().then(() => app.mount('#app'))
