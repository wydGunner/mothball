// Bumps the version everywhere, commits and tags it.
//   npm run release -- 0.3.0        (then: git push --follow-tags)
import { readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const v = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(v || '')) { console.error('usage: npm run release -- <major.minor.patch>'); process.exit(2); }

const edit = (rel, fn) => { const p = join(root, rel); writeFileSync(p, fn(readFileSync(p, 'utf8'))); };
edit('package.json', (s) => s.replace(/"version": "[^"]+"/, `"version": "${v}"`));
edit('src-tauri/tauri.conf.json', (s) => s.replace(/"version": "[^"]+"/, `"version": "${v}"`));
edit('src-tauri/Cargo.toml', (s) => s.replace(/^version = "[^"]+"/m, `version = "${v}"`));
for (const c of ['vault-core', 'bambu-tls', 'vault-stress']) edit(`crates/${c}/Cargo.toml`, (s) => s.replace(/^version = "[^"]+"/m, `version = "${v}"`));
// the lockfiles record our own version too (the first two "version"s in package-lock.json are ours)
let seen = 0;
edit('package-lock.json', (s) => s.replace(/"version": "[^"]+"/g, (m) => (seen++ < 2 ? `"version": "${v}"` : m)));
const locks = ['src-tauri/Cargo.lock', 'crates/vault-core/Cargo.lock', 'crates/bambu-tls/Cargo.lock', 'crates/vault-stress/Cargo.lock'];
for (const l of locks) edit(l, (s) => s.replace(/^(name = "(?:mothball|vault-core|bambu-tls|vault-stress)"\r?\nversion = )"[^"]+"/gm, `$1"${v}"`));

const git = (...a) => execFileSync('git', ['-C', root, ...a], { stdio: 'inherit' });
git('add', 'package.json', 'package-lock.json', 'src-tauri/tauri.conf.json', 'src-tauri/Cargo.toml', ...['vault-core', 'bambu-tls', 'vault-stress'].map((c) => `crates/${c}/Cargo.toml`), ...locks);
git('commit', '-m', `Release v${v}`);
git('tag', `v${v}`);
console.log(`Tagged v${v}. Push with: git push --follow-tags`);
