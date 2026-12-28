type Translate = (key: string, params?: Record<string, unknown>) => string;

// The server and older clients store these three actions as English sentences.
const SENTENCES: [RegExp, string][] = [
  [/^released to (.+)$/, 'workbench.history.released'],
  [/^rolled back in (.+)$/, 'workbench.history.rolledBack'],
  [/^restore version #(\d+)$/, 'workbench.history.restored'],
];

export function historyActionText(t: Translate, action: string) {
  for (const [pattern, key] of SENTENCES) {
    const match = pattern.exec(action);
    if (match) return t(key, { target: match[1] });
  }
  return action;
}
