// The checked-in WASM can lag the Rust workspace. Never overwrite that shared
// package when building just the playground. Pages builds it in the prior step.
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const app = fileURLToPath(new URL('.', import.meta.url));
const root = resolve(app, '../../..');
const crate = resolve(root, 'crates/ordo-wasm');
const pages = resolve(app, '../../packages/wasm/dist');
const manifest = readFileSync(resolve(crate, 'Cargo.toml'), 'utf8');
const version = manifest.match(/^version\s*=\s*"([^"]+)"/m)[1];
const ci = process.env.GITHUB_ACTIONS === 'true' && process.env.GITHUB_PAGES === 'true';
const dist = ci ? pages : resolve(app, 'node_modules/.ordo-wasm');
const binary = resolve(dist, 'ordo_wasm_bg.wasm');
const matches =
  existsSync(binary) &&
  existsSync(resolve(dist, 'ordo_wasm.js')) &&
  existsSync(resolve(dist, 'package.json')) &&
  JSON.parse(readFileSync(resolve(dist, 'package.json'), 'utf8')).version === version;
if (ci && !matches) throw Error('Pages must compile ordo-wasm before building the playground');
if (!ci) {
  const sources = [
    'Cargo.lock',
    'Cargo.toml',
    'crates/ordo-core',
    'crates/ordo-studio-format',
    'crates/ordo-derive',
    'crates/ordo-wasm',
  ];
  const builtAt = matches ? statSync(binary).mtimeMs : 0;
  function changed(path) {
    const stat = statSync(path);
    if (!stat.isDirectory()) return stat.mtimeMs > builtAt;
    return readdirSync(path).some((entry) => changed(resolve(path, entry)));
  }
  const newer = matches && sources.some((source) => changed(resolve(root, source)));
  if (!matches || newer) {
    execFileSync(
      'wasm-pack',
      ['build', '--target', 'web', '--out-dir', dist, '--out-name', 'ordo_wasm', '--release'],
      { cwd: crate, stdio: 'inherit' }
    );
  }
}
