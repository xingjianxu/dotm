<script setup lang="ts">
import { computed } from 'vue'
import { withBase } from 'vitepress'

const props = withDefaults(
  defineProps<{
    kind?: 'Module' | 'Feature'
    scope: 'system' | 'user'
    call: string
    path: string
    pkg: string
    pkgSource?: 'official' | 'aur' | 'archlinuxcn' | 'none'
    modules?: string[]
    validate?: string
    targets: string
  }>(),
  {
    kind: 'Module',
    pkgSource: 'official',
  },
)

const scopeText = computed(() => (props.scope === 'user' ? 'scope :user' : 'scope :system'))
const scopeDetail = computed(() =>
  props.scope === 'user'
    ? '需目标用户上下文（default_user / for_user）'
    : '整机单实例，default_user 下可直接调用',
)
const pkgSourceLabel = computed(() => {
  if (props.pkgSource === 'aur') return 'AUR 软件包'
  if (props.pkgSource === 'archlinuxcn') return 'Arch Linux CN 软件包'
  if (props.pkgSource === 'none') return '不安装软件包'
  return 'Arch 官方包'
})
const hasPreWriteValidate = computed(() => Boolean(props.validate))
const validateLabel = computed(() => props.validate ?? '构建期校验')
const moduleHref = (module: string) => withBase(`/builtin/modules/${module}.html`)
</script>

<template>
  <section class="dotm-builtin-meta" aria-label="配置单元概览">
    <div class="dotm-meta-pills">
      <span class="dotm-pill dotm-pill--neutral">内置 {{ kind }}</span>
      <span
        class="dotm-pill"
        :class="scope === 'user' ? 'dotm-pill--user' : 'dotm-pill--system'"
      >
        {{ scopeText }}
      </span>
      <span
        class="dotm-pill"
        :class="pkgSource === 'aur' ? 'dotm-pill--aur' : 'dotm-pill--neutral'"
      >
        {{ pkgSourceLabel }}
      </span>
      <span v-if="hasPreWriteValidate" class="dotm-pill dotm-pill--validate">
        落盘前校验
      </span>
    </div>

    <dl class="dotm-meta-grid">
      <div class="dotm-meta-item">
        <dt>调用方式</dt>
        <dd><code>{{ call }}</code></dd>
      </div>
      <div class="dotm-meta-item">
        <dt>固有作用域</dt>
        <dd>
          <code>{{ scopeText }}</code>
          <span class="dotm-meta-sub">{{ scopeDetail }}</span>
        </dd>
      </div>
      <div class="dotm-meta-item">
        <dt>逻辑路径</dt>
        <dd><code>{{ path }}</code></dd>
      </div>
      <div class="dotm-meta-item">
        <dt>默认软件包</dt>
        <dd>
          <code>{{ pkg }}</code>
          <span v-if="pkgSource !== 'none'" class="dotm-meta-sub">可传 package: nil 跳过</span>
        </dd>
      </div>
      <div v-if="modules?.length" class="dotm-meta-item">
        <dt>调用的内置 module</dt>
        <dd>
          <code v-for="(module, index) in modules" :key="module">
            <a :href="moduleHref(module)">{{ module }}</a><span v-if="index < modules.length - 1">、</span>
          </code>
        </dd>
      </div>
      <div class="dotm-meta-item">
        <dt>安全校验</dt>
        <dd><code>{{ validateLabel }}</code></dd>
      </div>
      <div class="dotm-meta-item">
        <dt>受管文件</dt>
        <dd class="dotm-meta-targets">{{ targets }}</dd>
      </div>
    </dl>
  </section>
</template>
