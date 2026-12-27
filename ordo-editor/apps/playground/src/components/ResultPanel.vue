<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import {
  ArrowRight,
  Check,
  AlertCircle,
  GitFork,
  Play,
  ChevronRight,
  Braces,
  CheckCircle2,
  Route,
  History,
  ListChecks,
  Clock3,
} from '@lucide/vue';
import type { Detail } from '../composables/useWorkbench';
import { decisive, pathDetails, type Run, type Comparison } from '../decision';
import { pretty, quickField } from '../scenarios';
import { t, resultLabel } from '../locale';
const props = defineProps<{
  entry?: Comparison;
  history: Comparison[];
  sample?: string;
  problem: string;
  busy: boolean;
  detail: Detail;
  compact?: boolean;
}>();
const emit = defineEmits<{
  tab: [detail: Detail];
  run: [];
  flow: [];
  load: [input: string];
  clear: [];
}>();
const trace = computed(() => (props.entry ? pathDetails(props.entry.current, t) : []));
const changed = computed(
  () =>
    props.entry?.original && props.entry?.original.result.code !== props.entry.current.result.code
);
const outputsDiffer = computed(
  () =>
    props.entry?.original &&
    pretty(props.entry.original.result.output) !== pretty(props.entry.current.result.output)
);
const comparison = computed(() =>
  [props.entry?.original, props.entry?.current].filter((r): r is Run => !!r)
);
const expanded = ref(false);
watch(
  () => props.entry,
  () => (expanded.value = false)
);
function limit(run: Run) {
  return quickField(run.rules, props.sample)?.value;
}
function outcome(run: Run) {
  return resultLabel(run.result.code);
}
function reason(run: Run) {
  const d = decisive(run, t);
  return (
    [d?.comparison, run.result.message].filter(Boolean).join(' · ') ||
    d?.expression ||
    run.result.code
  );
}
function duration(us: number) {
  return us === 0 ? '< 1 ms' : us + ' μs';
}
function stamp(time: number) {
  return new Date(time).toLocaleTimeString(undefined, { hour12: false });
}
function isReview(run: Run) {
  return ['PENDING_REVIEW', 'HUMAN_REVIEW', 'PENDING_2FA', 'BLOCKED', 'NO_MATCH'].includes(
    run.result.code
  );
}
</script>
<template>
  <div class="results" :class="{ compact }">
    <div class="result-tabs" :aria-label="t('运行详情', 'Run details', '執行詳情')">
      <button :aria-pressed="detail === 'result'" @click="emit('tab', 'result')">
        <ListChecks />{{ t('结果', 'Results', '結果') }}
      </button>
      <button :aria-pressed="detail === 'trace'" @click="emit('tab', 'trace')">
        <Route />{{ t('执行轨迹', 'Trace', '執行軌跡') }}
      </button>
      <button :aria-pressed="detail === 'history'" @click="emit('tab', 'history')">
        <History />{{ t('历史', 'History', '歷史')
        }}<small v-if="history.length">{{ history.length }}</small>
      </button>
    </div>
    <div class="results-content" aria-live="polite">
      <template v-if="detail === 'history'">
        <template v-if="history.length">
          <div class="pane-title">
            <span class="quiet">{{
              t('本文件最近的运行', 'Recent runs for this file', '此檔案最近的執行')
            }}</span
            ><button class="text-button" @click="emit('clear')">
              {{ t('清空', 'Clear', '清空') }}
            </button>
          </div>
          <details v-for="(item, i) in history" :key="item.time" class="history-row">
            <summary>
              <ChevronRight /><span class="quiet">{{ stamp(item.time) }}</span
              ><b>{{ outcome(item.current) }}</b
              ><span v-if="limit(item.current) != null">¥{{ limit(item.current) }}</span
              ><small>#{{ history.length - i }}</small>
            </summary>
            <p>{{ reason(item.current) }}</p>
            <pre>{{
              pretty({
                input: item.current.input,
                output: item.current.result.output,
                path: item.current.result.trace?.path,
              })
            }}</pre>
            <button class="outline" @click="emit('load', pretty(item.current.input))">
              {{ t('只载入输入', 'Reuse input only', '僅載入輸入') }}
            </button>
          </details></template
        >
        <p v-else class="empty">
          {{
            t(
              '这里会保留当前文件最近 20 次运行。',
              'The last 20 runs of this file will appear here.',
              '這裡會保留目前檔案最近 20 次執行。'
            )
          }}
        </p>
      </template>
      <div v-else-if="busy" class="empty">{{ t('正在运行…', 'Running…', '執行中…') }}</div>
      <div v-else-if="problem" class="error-state" role="alert">
        <AlertCircle />
        <div>
          <b>{{ t('暂时无法运行', 'Cannot run yet', '暫時無法執行') }}</b>
          <p>{{ problem }}</p>
        </div>
      </div>
      <div v-else-if="!entry" class="empty">
        <GitFork /><b>{{ t('等待试算', 'Ready to run', '等待試算') }}</b>
        <p>
          {{
            t(
              '用当前输入重新运行，查看最新结果。',
              'Run the current input to see the latest result.',
              '以目前輸入重新執行，查看最新結果。'
            )
          }}
        </p>
        <button class="outline" @click="emit('run')"><Play />{{ t('运行', 'Run', '執行') }}</button>
      </div>
      <template v-else-if="detail === 'trace'">
        <div class="pane-title">
          <h3>{{ t('本次路径', 'Current path', '本次路徑') }}</h3>
          <button class="text-button" @click="emit('flow')">
            {{ t('在画布查看', 'View on canvas', '在畫布查看') }}<ArrowRight />
          </button>
        </div>
        <ol class="trace-list">
          <li v-for="(step, i) in trace" :key="i">
            <span class="sequence">{{ i + 1 }}</span>
            <details>
              <summary>
                <b>{{ step.frame.name }}</b
                ><span>{{ step.comparison }}</span
                ><small>{{ duration(step.frame.duration_us) }}</small
                ><ChevronRight />
              </summary>

              <code>{{ step.expression || step.frame.id }}</code>
              <pre>{{ pretty(step.frame) }}</pre>
            </details>
          </li>
        </ol>
        <p v-if="!trace.length" class="quiet">
          {{ t('引擎没有返回轨迹。', 'No trace returned.', '引擎未回傳軌跡。') }}
        </p>
      </template>
      <template v-else>
        <div v-if="entry.original" class="compare-title">
          <h2>
            {{
              sample === 'refund' || sample === 'payment'
                ? t('同一笔订单，前后对比', 'Same order, two rules', '同一筆訂單，前後比較')
                : t('原规则与当前规则', 'Compare results', '原規則與目前規則')
            }}
          </h2>
          <span class="status" :class="{ different: changed || outputsDiffer }">{{
            changed
              ? t('决策改变', 'Decision changed', '決策改變')
              : outputsDiffer
                ? t('输出改变', 'Output changed', '輸出改變')
                : t('决策相同', 'Same decision', '決策相同')
          }}</span>
        </div>
        <div class="outcomes" :class="{ one: !entry.original }">
          <template v-for="(run, i) in comparison" :key="i">
            <span v-if="i" class="to"><ArrowRight /></span>
            <div class="outcome" :class="{ current: !entry.original || i }">
              <div class="caption">
                {{
                  entry.original && !i
                    ? t('原规则', 'Original', '原規則')
                    : t('当前规则', 'Current', '目前規則')
                }}<b v-if="limit(run) != null"> ¥{{ limit(run) }}</b>
              </div>
              <strong :class="{ review: isReview(run) }"
                ><Clock3 v-if="isReview(run)" /><CheckCircle2 v-else />{{ outcome(run) }}</strong
              >
              <p>{{ reason(run) }}</p>
            </div>
          </template>
        </div>
        <section class="explanation" v-if="trace.length">
          <div class="pane-title">
            <h3>{{ t('判定过程', 'How it was decided', '判定過程') }}</h3>
            <button class="text-button" @click="emit('flow')">
              {{ t('查看流程图', 'View flow', '查看流程圖') }}<ArrowRight />
            </button>
          </div>
          <ol class="trace-list short">
            <li v-for="(step, i) in trace" :key="i">
              <span class="sequence"
                ><Check v-if="i === trace.length - 1" /><template v-else>{{
                  i + 1
                }}</template></span
              >
              <div class="trace-row">
                <b>{{ step.frame.name }}</b
                ><span>{{
                  step.comparison ||
                  step.expression ||
                  (i === trace.length - 1 ? entry.current.result.code : step.frame.id)
                }}</span>
              </div>
            </li>
          </ol>
        </section>
        <div class="output">
          <button class="text-button" :aria-expanded="expanded" @click="expanded = !expanded">
            <Braces />{{ t('输入与输出', 'Input and output', '輸入與輸出')
            }}<ChevronRight :class="{ turn: expanded }" />
          </button>
          <span
            >{{ entry.mode?.toUpperCase() }} ·
            {{ duration(entry.current.result.duration_us) }}</span
          >
        </div>
        <pre v-if="expanded">{{
          pretty({
            input: entry.current.input,
            code: entry.current.result.code,
            output: entry.current.result.output,
            original: entry.original?.result.output,
          })
        }}</pre>
      </template>
    </div>
  </div>
</template>
