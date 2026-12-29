<script setup lang="ts">
/**
 * A labelled native input with its error below it. Password managers and screen
 * readers need attributes on the input itself that t-input doesn't pass on.
 */
import { computed, ref } from 'vue';
// Not <t-icon>, which loads every icon there is before anybody has signed in.
import { BrowseIcon, BrowseOffIcon } from 'tdesign-icons-vue-next';
import { useI18n } from 'vue-i18n';

const props = defineProps<{
  /** Also the id, so it must be the only field of this name on the page. */
  name: string;
  label: string;
  type?: 'text' | 'email' | 'password';
  autocomplete?: string;
  readonly?: boolean;
  /** Makes way for an error, which says the same or more. */
  hint?: string;
  error?: string;
}>();
const value = defineModel<string>({ required: true });
const { t } = useI18n();

const input = ref<HTMLInputElement | null>(null);
const revealed = ref(false);
const inputType = computed(() =>
  props.type === 'password' && revealed.value ? 'text' : props.type ?? 'text'
);
const describedBy = computed(() =>
  props.error ? `${props.name}-error` : props.hint ? `${props.name}-hint` : undefined
);

defineExpose({
  focus() {
    input.value?.focus();
    input.value?.select();
  },
});
</script>

<template>
  <div class="form-field" :class="{ 'has-error': error, 'has-reveal': type === 'password' }">
    <label :for="name">{{ label }}</label>
    <div class="form-field__box">
      <input
        :id="name"
        ref="input"
        v-model="value"
        :name="name"
        :type="inputType"
        :autocomplete="autocomplete"
        :aria-invalid="error ? true : undefined"
        :aria-describedby="describedBy"
        :aria-required="!readonly"
        :readonly="readonly"
        :autocapitalize="type ? 'none' : undefined"
        :spellcheck="false"
      />
      <!-- Clicking it leaves the cursor where it is. -->
      <button
        v-if="type === 'password'"
        type="button"
        class="form-field__reveal"
        :aria-label="t('auth.showPassword')"
        :aria-pressed="revealed"
        :aria-controls="name"
        @mousedown.prevent
        @click="revealed = !revealed"
      >
        <component :is="revealed ? BrowseIcon : BrowseOffIcon" size="16px" />
      </button>
    </div>
    <p v-if="hint && !error" :id="`${name}-hint`" class="form-field__hint">{{ hint }}</p>
    <!-- Stays in the page while empty, so that a new error is read out. -->
    <p :id="`${name}-error`" class="form-field__error" aria-live="polite">{{ error }}</p>
  </div>
</template>

<style scoped>
.form-field label {
  display: block;
  margin-bottom: 6px;
  font-size: 13px;
  font-weight: 500;
  color: var(--ordo-text-primary);
}

.form-field__box {
  position: relative;
}

.form-field input {
  width: 100%;
  height: 40px;
  padding: 0 12px;
  border: 1px solid var(--ordo-control-border);
  border-radius: var(--ordo-radius-md);
  background: var(--ordo-bg-input);
  color: var(--ordo-text-primary);
  font: inherit;
  font-size: 14px;
}

.has-reveal input {
  padding-right: 42px;
}

.form-field input:read-only {
  border-color: transparent;
  background: var(--ordo-hover-bg);
  text-overflow: ellipsis;
}

.form-field input:not(:read-only):hover {
  border-color: var(--ordo-accent);
}

.form-field input:focus {
  border-color: var(--ordo-accent);
  outline: 1px solid var(--ordo-accent);
}

.has-error input,
.has-error input:hover {
  border-color: var(--ordo-error);
}

.has-error input:focus {
  border-color: var(--ordo-error);
  outline-color: var(--ordo-error);
}

/* The browser paints saved logins light blue, also on a dark page. */
.form-field input:autofill {
  box-shadow: inset 0 0 0 40px var(--ordo-bg-input);
  -webkit-text-fill-color: var(--ordo-text-primary);
  caret-color: var(--ordo-text-primary);
}

.form-field__reveal {
  position: absolute;
  top: 4px;
  right: 4px;
  width: 32px;
  height: 32px;
  padding: 0;
  border: 0;
  border-radius: var(--ordo-radius-md);
  display: grid;
  place-items: center;
  background: none;
  color: var(--ordo-text-secondary);
  cursor: pointer;
}

.form-field__reveal:hover {
  background: var(--ordo-hover-bg);
}

.form-field__reveal:focus-visible {
  outline: 2px solid var(--ordo-accent);
  outline-offset: -2px;
}

.form-field__hint,
.form-field__error {
  margin: 6px 0 0;
  font-size: 12px;
  color: var(--ordo-text-secondary);
}

.form-field__error {
  color: var(--ordo-error);
}

.form-field__error:empty {
  margin: 0;
}

/* Phones zoom the page into inputs with smaller text. */
@media (max-width: 700px) {
  .form-field input {
    font-size: 16px;
  }
}
</style>
