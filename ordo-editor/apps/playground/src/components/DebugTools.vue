<script setup lang="ts">
import { computed, defineAsyncComponent, ref, watch } from 'vue';
import { eval_expression } from '@ordo-engine/wasm';
import {
  RuleExecutor,
  type JITRulesetAnalysis,
  type JITSchema,
  type RuleSet,
  type ExecutionOptions,
} from '@ordo-engine/editor-core';
import { OrdoSchemaEditor, OrdoPerformancePanel } from '@ordo-engine/editor-vue';
import { Play, Braces, Cpu, Network, Bug } from '@lucide/vue';
import { t } from '../locale';
import { pretty } from '../scenarios';
import { errorText, parseInput } from '../decision';
const DebugPage = defineAsyncComponent(() => import('../pages/DebugPage.vue'));
const props = defineProps<{ rules?: RuleSet; input: string; sample?: string; busy: boolean }>();
const emit = defineEmits<{ remote: [options: ExecutionOptions] }>();
const tab = ref<'expression' | 'vm' | 'jit' | 'remote'>('expression');
const endpoint = ref('http://localhost:8080');
const remoteMode = ref<'http' | 'jit'>('http');
const context = ref(props.input);
const expression = ref(
  props.sample === 'refund' || props.sample === 'payment'
    ? 'order.amount * 2'
    : props.sample === 'shipping'
      ? 'subtotal * 2'
      : '1 + 2'
);
const output = ref('');
const error = ref('');
const schema = ref<JITSchema | null>(null);
const analysis = ref<JITRulesetAnalysis | null>(null);
const parsed = computed(() => {
  try {
    return parseInput(context.value, t);
  } catch {
    return null;
  }
});
watch([context, expression, tab, () => props.rules], () => {
  error.value = '';
  output.value = '';
  analysis.value = null;
});
async function evaluate() {
  try {
    const input = parseInput(context.value, t);
    output.value = pretty(
      JSON.parse(await eval_expression(expression.value, JSON.stringify(input)))
    );
    error.value = '';
  } catch (e) {
    error.value = errorText(e);
  }
}
async function analyze() {
  if (!props.rules) return;
  try {
    analysis.value = await new RuleExecutor().analyzeJitCompatibility(props.rules);
  } catch (e) {
    error.value = errorText(e);
  }
}
function send() {
  try {
    const url = new URL(endpoint.value);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw Error();
    emit('remote', {
      mode: remoteMode.value,
      httpEndpoint: url.href.replace(/\/$/, ''),
      jitSchema: schema.value ?? undefined,
    });
  } catch {
    error.value = t(
      '请输入有效的 HTTP 服务地址',
      'Enter an HTTP server URL',
      '請輸入有效的 HTTP 服務位址'
    );
  }
}
</script>
<template>
  <div class="debug-tools">
    <div class="tool-picker">
      <button :aria-pressed="tab === 'expression'" @click="tab = 'expression'">
        <Braces />{{ t('本地表达式', 'Expression', '本機運算式') }}
      </button>
      <button :aria-pressed="tab === 'vm'" @click="tab = 'vm'">
        <Bug />{{ t('虚拟机调试', 'VM debugger', '虛擬機除錯') }}
      </button>
      <button :aria-pressed="tab === 'jit'" @click="tab = 'jit'">
        <Cpu />{{ t('性能与结构', 'JIT & schema', '效能與結構') }}
      </button>
      <button :aria-pressed="tab === 'remote'" @click="tab = 'remote'">
        <Network />{{ t('服务器执行', 'Server run', '伺服器執行') }}
      </button>
    </div>
    <div v-if="error" role="alert" class="error-state">{{ error }}</div>
    <div class="debug-board" v-if="tab === 'expression'">
      <div>
        <h2>{{ t('表达式', 'Expression', '運算式') }}</h2>
        <form class="actions" @submit.prevent="evaluate">
          <input v-model="expression" class="box" aria-label="Expression" /><button class="primary">
            <Play />{{ t('求值', 'Evaluate', '求值') }}
          </button>
        </form>
        <label for="context">{{ t('上下文', 'Context', '上下文') }} · JSON</label>
        <textarea id="context" class="request-json" v-model="context" spellcheck="false"></textarea>
        <button class="text-button" @click="context = input">
          {{ t('恢复当前输入', 'Use current input', '還原目前輸入') }}
        </button>
      </div>
      <div>
        <h2>{{ t('求值结果', 'Result', '運算結果') }}</h2>
        <pre v-if="output">{{ output }}</pre>
        <p v-else class="quiet">
          {{
            t(
              '使用浏览器内的 WASM 运行，无需连接服务器。',
              'Evaluated locally with WASM. No server needed.',
              '由瀏覽器的 WASM 執行，無須連線。'
            )
          }}
        </p>
      </div>
    </div>
    <DebugPage v-else-if="tab === 'vm'" :external-ruleset="rules" :input="input" />
    <div v-else-if="tab === 'jit'" class="debug-board">
      <OrdoSchemaEditor v-model="schema" />
      <div>
        <h2>{{ t('JIT 兼容性', 'JIT compatibility', 'JIT 相容性') }}</h2>
        <button class="outline" @click="analyze" :disabled="!rules">
          {{ t('在本地分析规则', 'Analyze locally', '在本機分析規則') }}
        </button>
        <details v-if="analysis" open>
          <summary>
            {{ analysis.compatibleCount }} / {{ analysis.totalExpressions }}
            {{ t('个表达式兼容', 'expressions compatible', '個運算式相容') }}
          </summary>
          <pre>{{ pretty(analysis) }}</pre>
        </details>
        <p class="quiet">
          {{
            t(
              '性能对比会把当前规则和数据发送到指定服务。',
              'Benchmarking sends rules and input to this server.',
              '效能比較會傳送規則和輸入到指定伺服器。'
            )
          }}
        </p>
        <input aria-label="HTTP endpoint" class="box" v-model="endpoint" />
        <OrdoPerformancePanel
          v-if="parsed && rules"
          :ruleset="rules"
          :input="parsed"
          :schema="schema"
          :http-endpoint="endpoint"
          :jit-analysis="analysis"
        />
      </div>
    </div>
    <div v-else class="remote-panel">
      <h2>{{ t('服务器执行', 'Server run', '伺服器執行') }}</h2>
      <p>
        {{
          t(
            '这会向指定服务发送当前规则和输入。HTTP 模式及 JIT 回退可能写入同名规则，请只使用自己的测试服务。',
            'This sends the rule and input to your server. HTTP and JIT fallback can write a rule with the same name. Use your own test server.',
            '將傳送規則和輸入，HTTP 與 JIT 回退可能寫入同名規則。請只使用自己的測試服務。'
          )
        }}
      </p>
      <form @submit.prevent="send" class="actions">
        <select class="box" v-model="remoteMode" aria-label="Mode">
          <option value="http">HTTP</option>
          <option value="jit">JIT</option></select
        ><input
          class="box"
          aria-label="HTTP endpoint"
          v-model="endpoint"
          type="url"
          required
        /><button :disabled="busy || !rules" class="primary">
          {{ t('发送并运行', 'Send and run', '傳送並執行') }}
        </button>
      </form>
      <pre>{{ input }}</pre>
    </div>
  </div>
</template>
