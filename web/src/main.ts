import { createApp } from 'vue'
import App from './App.vue'
import { t } from './i18n'
import { router } from './router'
import './styles/tokens.css'
import './styles/base.css'
import './styles/find-read.css'
import './styles/edit-drawer.css'
import './styles/g1b-manage.css'
import './styles/doujin.css'
import './styles/novel.css'
import { initializeTheme } from './styles/theme'
import { initializeAppearance } from './lib/appearance'

initializeTheme()
initializeAppearance(window.location.pathname)
document.title = t('pageTitle')
createApp(App).use(router).mount('#app')
