<script setup lang="ts">
/** The one time a link can be seen: the server only keeps a hash of its token. */
import { computed, ref } from 'vue';
import { useRouter } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { MessagePlugin } from 'tdesign-vue-next';

const props = defineProps<{ token: string; renewed: boolean }>();
const emit = defineEmits<{ close: [] }>();
const router = useRouter();
const { t } = useI18n();

const visible = ref(true);
const copied = ref(false);
const input = ref<HTMLInputElement | null>(null);
const link = computed(
  () => location.origin + router.resolve({ name: 'invite', hash: `#${props.token}` }).href
);

async function copy() {
  input.value?.select();
  try {
    await navigator.clipboard.writeText(link.value);
    copied.value = true;
  } catch {
    // Browsers keep the clipboard from pages served over plain http.
    copied.value = document.execCommand('copy');
  }
  if (!copied.value) MessagePlugin.warning(t('member.copyFailed'));
}
</script>

<template>
  <t-dialog
    v-model:visible="visible"
    :header="t('member.linkTitle')"
    :cancel-btn="t('common.close')"
    :confirm-btn="t(copied ? 'member.linkCopied' : 'member.copyLink')"
    :close-on-overlay-click="false"
    width="480px"
    @confirm="copy"
    @closed="emit('close')"
  >
    <input
      ref="input"
      class="link"
      readonly
      :value="link"
      :aria-label="t('member.linkTitle')"
      @focus="input?.select()"
    />
    <p class="terms">{{ t(renewed ? 'member.linkRenewed' : 'member.linkTerms') }}</p>
  </t-dialog>
</template>

<style scoped>
.link {
  width: 100%;
  height: 40px;
  padding: 0 12px;
  border: 1px solid var(--ordo-control-border);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-input);
  color: var(--ordo-text-primary);
  font-family: var(--ordo-font-mono, monospace);
  font-size: 13px;
  text-overflow: ellipsis;
}

.link:focus-visible {
  outline: 2px solid var(--ordo-accent);
}

.terms {
  margin: 12px 0 0;
  font-size: 13px;
  color: var(--ordo-text-secondary);
}
</style>
