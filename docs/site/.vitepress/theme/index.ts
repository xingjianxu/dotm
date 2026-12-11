import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import BuiltinCatalog from './components/BuiltinCatalog.vue'
import BuiltinMeta from './components/BuiltinMeta.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('BuiltinMeta', BuiltinMeta)
    app.component('BuiltinCatalog', BuiltinCatalog)
  },
} satisfies Theme
