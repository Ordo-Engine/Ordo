import { readFileSync } from 'node:fs';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import { afterEach, expect, it, vi } from 'vitest';
import { usePreferencesStore } from './preferences';

const html = readFileSync(new URL('../../index.html', import.meta.url), 'utf8');
const inline = /<script>([\s\S]*?)<\/script>/.exec(html)![1];

/** A page with this saved choice on a system with this theme. */
function page(saved: string | null, systemDark: boolean) {
  const attributes: Record<string, string> = {};
  const root = {
    style: {} as { colorScheme?: string },
    setAttribute: (name: string, value: string) => void (attributes[name] = value),
  };
  const system = { matches: systemDark, listeners: [] as (() => void)[] };
  const matchMedia = () => ({
    get matches() {
      return system.matches;
    },
    addEventListener: (_: string, listener: () => void) => system.listeners.push(listener),
  });
  vi.stubGlobal('localStorage', { getItem: () => saved, setItem: () => {} });
  vi.stubGlobal('matchMedia', matchMedia);
  vi.stubGlobal('window', { matchMedia });
  vi.stubGlobal('document', { documentElement: root });
  return { system, shown: () => ({ ...attributes, colorScheme: root.style.colorScheme }) };
}

const looks = (theme: string) => ({
  'data-theme': theme,
  'theme-mode': theme,
  colorScheme: theme,
});

afterEach(() => void vi.unstubAllGlobals());

it.each([
  [null, true, 'light'],
  ['light', true, 'light'],
  ['dark', false, 'dark'],
  ['system', true, 'dark'],
  ['system', false, 'light'],
])('saved %s, system dark %s: opens %s', (saved, systemDark, expected) => {
  const first = page(saved, systemDark);
  new Function(inline)();
  expect(first.shown()).toEqual(looks(expected));

  const app = page(saved, systemDark);
  setActivePinia(createPinia());
  usePreferencesStore();
  expect(app.shown()).toEqual(looks(expected));
});

it('comes before anything that paints', () => {
  expect(html.indexOf('<script>')).toBeLessThan(html.indexOf('</head>'));
});

it('follows the system while the app is open, and only when asked to', async () => {
  const { system, shown } = page('system', false);
  setActivePinia(createPinia());
  const preferences = usePreferencesStore();
  system.matches = true;
  system.listeners.forEach((listener) => listener());
  expect(shown()).toEqual(looks('dark'));

  preferences.setTheme('light');
  await nextTick();
  system.listeners.forEach((listener) => listener());
  expect(shown()).toEqual(looks('light'));
});
