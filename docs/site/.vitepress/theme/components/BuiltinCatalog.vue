<script setup lang="ts">
import { withBase } from 'vitepress'

export interface BuiltinCatalogItem {
  name: string
  link: string
  scope: 'system' | 'user'
  pkg: string
  pkgSource?: 'official' | 'aur' | 'archlinuxcn' | 'none'
  summary: string
  targets: string
}

defineProps<{
  items: BuiltinCatalogItem[]
}>()

function normalizeHref(link: string): string {
  const normalized = link.endsWith('/') || link.endsWith('.html') ? link : `${link}.html`
  return withBase(normalized)
}
</script>

<template>
  <div class="dotm-catalog-grid">
    <a
      v-for="item in items"
      :key="item.name"
      class="dotm-catalog-card"
      :href="normalizeHref(item.link)"
    >
      <div class="dotm-catalog-head">
        <span class="dotm-catalog-name">{{ item.name }}</span>
        <div class="dotm-catalog-tags">
          <span
            class="dotm-pill"
            :class="item.scope === 'user' ? 'dotm-pill--user' : 'dotm-pill--system'"
          >
            :{{ item.scope }}
          </span>
          <span
            class="dotm-pill"
            :class="item.pkgSource === 'aur' ? 'dotm-pill--aur' : 'dotm-pill--neutral'"
          >
            {{ item.pkg }}
          </span>
        </div>
      </div>
      <p class="dotm-catalog-summary">{{ item.summary }}</p>
      <div class="dotm-catalog-footer">
        <span class="dotm-catalog-targets" :title="item.targets">{{ item.targets }}</span>
        <span class="dotm-catalog-arrow" aria-hidden="true">→</span>
      </div>
    </a>
  </div>
</template>
