/// <reference types="vitest" />
import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';
import { readFileSync } from 'node:fs';
import { resolve } from 'path';

const packagesPath = resolve(__dirname, '../../packages');

const wasmDir =
  process.env.GITHUB_ACTIONS === 'true' && process.env.GITHUB_PAGES === 'true'
    ? resolve(packagesPath, 'wasm/dist')
    : resolve(__dirname, 'node_modules/.ordo-wasm');
const { version } = JSON.parse(readFileSync(resolve(wasmDir, 'package.json'), 'utf8'));
export default defineConfig({
  define: { __WASM_VERSION__: JSON.stringify(version) },
  // GitHub Pages 部署路径
  base: process.env.GITHUB_PAGES === 'true' ? '/Ordo/' : '/',
  plugins: [vue()],
  // The cell regression uses Vue's client renderer, even in Node.
  test: { testTransformMode: { web: ['**/tableCell.test.ts'] } },
  resolve: {
    alias: {
      '@': resolve(__dirname, 'src'),
      '@ordo-engine/wasm': resolve(wasmDir, 'ordo_wasm.js'),
      '@ordo-engine/editor-core': resolve(packagesPath, 'core/src/index.ts'),
      '@ordo-engine/editor-vue': resolve(packagesPath, 'vue/src/index.ts'),
    },
  },
  server: {
    port: 3001,
    open: false,
    strictPort: false,
    fs: {
      // Allow serving files from the monorepo root
      allow: [
        resolve(__dirname, '..'), // apps folder
        packagesPath, // packages folder
        resolve(__dirname, '../../node_modules'), // root node_modules
      ],
    },
  },
  // Optimize deps to avoid issues with Vue Flow
  optimizeDeps: {
    exclude: ['@ordo-engine/wasm'],
    include: [
      '@vue-flow/core',
      '@vue-flow/background',
      '@vue-flow/controls',
      '@vue-flow/minimap',
      '@vue-flow/node-resizer',
      'dagre',
    ],
  },
});
