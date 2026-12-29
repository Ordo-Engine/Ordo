<script setup lang="ts">
import { computed } from 'vue';
import { useI18n } from 'vue-i18n';
import type {
  ConceptChange,
  FieldChange,
  GraphDiff,
  RulesetDiff,
  StepChange,
} from '@/utils/ruleset-diff';

const props = defineProps<{ diff: RulesetDiff; concepts?: ConceptChange[] }>();
const { t, locale } = useI18n();

const ORDER = { modified: 0, added: 1, removed: 2 };

interface Section {
  key: string;
  title: string;
  type?: StepChange['type'];
  kind?: StepChange['kind'];
  /** The sub-rule a step belongs to. */
  within?: string;
  /** Set for concepts: the concepts computed from it. */
  usedBy?: string[];
  changes: FieldChange[];
}

function sections(graph: GraphDiff, within?: string): Section[] {
  const prefix = within ? `${within}/` : '';
  const steps = [...graph.steps].sort((a, b) => ORDER[a.kind] - ORDER[b.kind]);
  return [
    ...(graph.config.length
      ? [
          {
            key: `${prefix}config`,
            title: t('workbench.diffConfig'),
            within,
            changes: graph.config,
          },
        ]
      : []),
    ...steps.map((step) => ({
      key: `${prefix}step/${step.id}`,
      title: step.name,
      type: step.type,
      kind: step.kind,
      within,
      changes: step.changes,
    })),
  ];
}

const conceptSections = computed<Section[]>(() =>
  (props.concepts ?? []).map(({ name, kind, before, after, usedBy }) => ({
    key: `concept/${name}`,
    title: name,
    kind,
    usedBy,
    changes: [{ field: 'expression', before, after }],
  }))
);
const all = computed(() => [
  ...sections(props.diff),
  ...props.diff.subRules.flatMap((sub) => sections(sub, sub.name)),
  ...conceptSections.value,
]);
const list = (names: string[]) => new Intl.ListFormat(locale.value).format(names);
const count = (kind: string) => all.value.filter((section) => section.kind === kind).length;
</script>

<template>
  <div class="diff">
    <p v-if="!all.length && !diff.unknownSubRules.length" class="diff__empty">
      {{ t(concepts ? 'workbench.diffNone' : 'workbench.diffWithoutConcepts') }}
    </p>
    <p v-else class="diff__count">
      <span>{{ t('workbench.diffModified', { n: count('modified') }) }}</span>
      <span>{{ t('workbench.diffAdded', { n: count('added') }) }}</span>
      <span>{{ t('workbench.diffRemoved', { n: count('removed') }) }}</span>
    </p>

    <p v-for="name in diff.unknownSubRules" :key="name" class="diff__unknown" role="alert">
      {{ t('workbench.subRuleUnknown', { name }) }}
    </p>

    <section v-for="section in all" :key="section.key" class="diff__step">
      <h3>
        {{ section.title }}
        <small v-if="section.type">{{ t(`workbench.type.${section.type}`) }}</small>
        <small v-if="section.within"
          >{{ t('workbench.type.sub_rule') }} <code>{{ section.within }}</code></small
        >
        <small v-if="section.usedBy">
          {{ t('workbench.type.concept') }} ·
          {{
            section.usedBy.length
              ? t('workbench.conceptAffectsVia', { names: list(section.usedBy) })
              : t('workbench.conceptAffects')
          }}
        </small>
        <em v-if="section.kind" :class="`is-${section.kind}`">{{
          t(`workbench.kind.${section.kind}`)
        }}</em>
      </h3>
      <dl>
        <div v-for="(c, i) in section.changes" :key="i" class="diff__row">
          <dt>
            {{ t(`workbench.field.${c.field}`) }}
            <code v-if="c.key">{{ c.key }}</code>
          </dt>
          <dd :class="{ 'is-pair': c.before !== null && c.after !== null }">
            <del v-if="c.before !== null">{{ c.before }}</del>
            <ins v-if="c.after !== null" :class="{ 'is-plain': section.usedBy && !section.kind }">{{
              c.after
            }}</ins>
          </dd>
        </div>
      </dl>
    </section>
  </div>
</template>

<style scoped>
.diff p {
  margin: 0;
}

.diff__empty {
  padding: 32px 16px;
  text-align: center;
  color: var(--ordo-text-secondary);
}

.diff__count {
  padding: 10px 16px;
  display: flex;
  flex-wrap: wrap;
  gap: 4px 16px;
  font-size: 13px;
  color: var(--ordo-text-secondary);
}

.diff__unknown {
  padding: 8px 16px;
  border-top: 1px solid var(--ordo-border-light);
  background: var(--ordo-warning-bg);
  color: var(--ordo-warning);
  font-size: 13px;
}

.diff__step {
  border-top: 1px solid var(--ordo-border-light);
  padding: 12px 16px 14px;
}

.diff__step h3 {
  margin: 0 0 8px;
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 8px;
  font-size: 14px;
  font-weight: 600;
}

.diff__step small {
  font-size: 12px;
  font-weight: 400;
  color: var(--ordo-text-secondary);
}

.diff__step em {
  margin-left: auto;
  font-size: 12px;
  font-style: normal;
  font-weight: 500;
}

.is-modified {
  color: var(--ordo-warning);
}

.is-added {
  color: var(--ordo-success);
}

.is-removed {
  color: var(--ordo-error);
}

dl {
  margin: 0;
}

.diff__row {
  display: grid;
  grid-template-columns: 148px minmax(0, 1fr);
  gap: 12px;
  padding: 3px 0;
}

dt {
  padding: 4px 0;
  font-size: 13px;
  line-height: 18px;
  color: var(--ordo-text-secondary);
  overflow-wrap: anywhere;
}

code {
  font: 12px var(--ordo-font-mono);
}

dd {
  margin: 0;
  display: grid;
  gap: 6px;
}

dd.is-pair {
  grid-template-columns: repeat(auto-fit, minmax(min(220px, 100%), 1fr));
}

del,
ins {
  padding: 4px 8px 4px 24px;
  border-radius: var(--ordo-radius-md);
  font: 13px/18px var(--ordo-font-mono);
  text-decoration: none;
  text-indent: -16px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

del {
  background: var(--ordo-error-bg);
  color: var(--ordo-error);
}

del::before {
  content: '− ';
}

ins {
  background: var(--ordo-success-bg);
  color: var(--ordo-success);
}

ins::before {
  content: '+ ';
}

ins.is-plain {
  padding-left: 8px;
  background: var(--ordo-bg-toolbar);
  color: var(--ordo-text-primary);
  text-indent: 0;
}

ins.is-plain::before {
  content: none;
}

@media (max-width: 720px) {
  .diff__row {
    grid-template-columns: minmax(0, 1fr);
    gap: 0;
  }
}
</style>
