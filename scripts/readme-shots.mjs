// Makes the screenshots in the README from a small made-up vault.
//
//   cargo build --manifest-path crates/vault-core/Cargo.toml --bin vault-devserver
//   npm run build:ui
//   npm run shots:readme        (writes docs/images/*.png)
import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, 'docs/images');
mkdirSync(out, { recursive: true });
const tmp = mkdtempSync(join(tmpdir(), 'mothball-shots-'));
const put = (rel, data) => { const p = join(tmp, rel); mkdirSync(dirname(p), { recursive: true }); writeFileSync(p, data); };

// ---- a twisted lampshade as an ASCII STL
function lampStl() {
  const sides = 72, rings = 60, tris = [];
  const pt = (i, j) => {
    const t = j / rings, a = (i / sides) * Math.PI * 2 + t * 1.1;
    const r = 46 + 13 * Math.sin(t * Math.PI) - 9 * t + 3.4 * Math.cos(12 * (i / sides) * Math.PI * 2);
    return [r * Math.cos(a), r * Math.sin(a), t * 130].map((x) => x.toFixed(3)).join(' ');
  };
  const tri = (a, b, c) => tris.push(`facet normal 0 0 0\nouter loop\nvertex ${a}\nvertex ${b}\nvertex ${c}\nendloop\nendfacet`);
  for (let j = 0; j < rings; j++) for (let i = 0; i < sides; i++) { const a = pt(i, j), b = pt(i + 1, j), c = pt(i + 1, j + 1), d = pt(i, j + 1); tri(a, b, c); tri(a, c, d); }
  for (const [j, z] of [[0, 0], [rings, 130]]) for (let i = 0; i < sides; i++) j ? tri(pt(i, j), pt(i + 1, j), `0 0 ${z}`) : tri(pt(i + 1, j), pt(i, j), `0 0 ${z}`);
  return `solid lamp\n${tris.join('\n')}\nendsolid lamp\n`;
}
put('Projects/Twisted Lamp/shade.stl', lampStl());
put('Projects/Twisted Lamp/base.stl', lampStl().replaceAll('lamp', 'base'));
put('Projects/Twisted Lamp/print settings.txt', 'Shade: vase mode, 0.6 mm line width\nBase: 4 walls, 15% infill\n');

const kart = (drift) => `using UnityEngine;

public class KartController : MonoBehaviour
{
    public float acceleration = 18f;
    public float steering = 72f;
${drift}
    void FixedUpdate()
    {
        float turn = Input.GetAxis("Horizontal") * steering;
        transform.Rotate(0f, turn * Time.fixedDeltaTime, 0f);
    }
}
`;
put('Projects/Kart Racer/Scripts/KartController.cs', kart('    public float driftGrip = 0.80f;'));
put('Projects/Kart Racer/Scripts/LapTimer.cs', 'public class LapTimer { }\n');
put('Projects/Kart Racer/Tracks/harbor.json', '{ "laps": 3, "name": "Harbor" }\n');
put('Projects/Trail Map/index.html', '<!doctype html><title>Trail map</title>\n');
put('Projects/Trail Map/map.js', 'export const trails = [];\n');
put('Projects/Trail Map/style.css', 'body { margin: 0 }\n');

const port = 15000 + Math.floor(Math.random() * 1000);
const srv = spawn(join(root, 'crates/vault-core/target/debug', process.platform === 'win32' ? 'vault-devserver.exe' : 'vault-devserver'), [join(tmp, 'data'), join(root, 'ui/dist'), String(port)], { stdio: 'ignore' });
let browser;
try {
  await new Promise((r) => setTimeout(r, 800));
  browser = await chromium.launch({ args: ['--use-gl=swiftshader', '--enable-webgl', '--ignore-gpu-blocklist'] });
  const context = await browser.newContext({ viewport: { width: 1440, height: 860 }, deviceScaleFactor: 1.5 });
  const page = await context.newPage();

  // ---- pictures for the project cards
  const art = async (rel, svg) => {
    await page.setViewportSize({ width: 960, height: 540 });
    await page.setContent(`<body style="margin:0">${svg}</body>`);
    put(rel, await page.screenshot());
  };
  const wrap = (s) => `<svg xmlns="http://www.w3.org/2000/svg" width="960" height="540" viewBox="0 0 960 540">${s}</svg>`;
  await art('Projects/Kart Racer/cover.png', wrap(`<defs><linearGradient id="s" x2="0" y2="1"><stop stop-color="#141a3a"/><stop offset="1" stop-color="#8a4fd0"/></linearGradient></defs><rect width="960" height="540" fill="url(#s)"/><circle cx="700" cy="235" r="78" fill="#ffb3d9"/><path d="M0 300 180 190 330 290 500 170 690 300 830 220 960 300V540H0Z" fill="#23204f"/><path d="M0 320H960V540H0Z" fill="#151433"/><path d="M440 320H520L860 540H100Z" fill="#2c2a55"/><path d="M476 330h8l6 40h-20zM466 395h28l10 60h-48zM450 485h60l12 55h-84z" fill="#ffb3d9"/>`));
  const ribs = Array.from({ length: 13 }, (_, i) => { const x = 375 + i * 17.5; return `<path d="M${x} 110C${x + 60} 210 ${x - 40} 300 ${x + 12} 400" fill="none" stroke="#c97a2b" stroke-width="3" opacity=".55"/>`; }).join('');
  await art('Projects/Twisted Lamp/photo.png', wrap(`<defs><radialGradient id="g"><stop stop-color="#ffd48a" stop-opacity=".75"/><stop offset="1" stop-color="#ffd48a" stop-opacity="0"/></radialGradient></defs><rect width="960" height="540" fill="#1b1512"/><circle cx="480" cy="250" r="330" fill="url(#g)"/><rect y="430" width="960" height="110" fill="#33241a"/><path d="M380 110H580C640 210 640 310 590 400H370C320 310 320 210 380 110Z" fill="#ffd99a"/>${ribs}<rect x="420" y="400" width="120" height="36" rx="6" fill="#0f0c0a"/>`));

  // ---- fill the vault
  await page.setViewportSize({ width: 1440, height: 860 });
  await page.goto(`http://127.0.0.1:${port}`);
  const api = async (cmd, args = {}) => {
    const r = await page.evaluate(async ([c, a]) => (await fetch('/api/' + c, { method: 'POST', body: JSON.stringify(a) })).json(), [cmd, args]);
    if (!r.ok) throw new Error(`${cmd}: ${r.error}`);
    return r.data;
  };
  const add = async (name, category, description) => {
    const p = await api('projects.create', { name, category, description, linkPath: join(tmp, 'Projects', name) });
    await api('files.scan', { projectId: p.id });
    return p.id;
  };
  const game = await add('Kart Racer', 'game', 'Arcade racer with three tracks');
  const lamp = await add('Twisted Lamp', '3d-printing', 'Vase-mode shade with a weighted base');
  await add('Trail Map', 'software', 'Offline map of local trails');
  const file = async (projectId, name) => (await api('files.list', { projectId })).find((f) => f.path.endsWith(name));

  const shade = await file(lamp, 'shade.stl');
  await api('files.saveDocs', { id: shade.id, docs: { purpose: 'The shade. Print in vase mode, no supports.', warnings: 'Keep the bulb under 5 W: LED only.' } });
  await api('timeline.journal', { projectId: game, summary: 'Harbor track is playable start to finish' });
  const ctl = await file(game, 'KartController.cs');
  const cur = await api('files.readText', { id: ctl.id });
  await api('versions.smartSave', { id: ctl.id, text: kart('    public float driftGrip = 0.65f;\n    public float driftBoost = 1.25f;'), expectedSha: cur.sha256, backupBefore: true, name: 'Before drift boost', description: 'Drifting felt too sticky, so less grip and a small boost out of corners' });
  await api('tasks.create', { projectId: game, title: 'Kart clips the harbor wall', kind: 'bug' });

  // ---- screenshots
  await page.evaluate(() => { localStorage.setItem('pv.tipsSeen', '1'); localStorage.setItem('pv.maxTabs', '1'); });
  const home = async () => { await page.goto(`http://127.0.0.1:${port}`); await page.getByText('Twisted Lamp').first().waitFor(); };
  const shot = async (name) => {
    while (await page.locator('.toast button').count()) await page.locator('.toast button').first().click();
    await page.mouse.move(110, 600); // empty part of the sidebar: no tooltips
    // Mothball runs on Windows; the test server may not
    await page.evaluate((dir) => {
      const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      while (w.nextNode()) if (w.currentNode.data.includes(dir)) w.currentNode.data = w.currentNode.data.replace(dir, 'D:').replaceAll('/', '\\');
    }, tmp);
    await page.waitForTimeout(700);
    await page.screenshot({ path: join(out, name) });
    console.log('docs/images/' + name);
  };
  const openProject = async (name, tab) => {
    await home();
    await page.locator('aside, nav, .sidebar').getByText(name).first().click().catch(() => page.getByText(name).first().click());
    await page.locator('.tabs button, [role=tab], .ptab, button').filter({ hasText: new RegExp(`^${tab}`) }).first().click();
  };
  await home();
  await page.waitForTimeout(1500);
  await shot('dashboard.png');

  await openProject('Kart Racer', 'Timeline');
  await page.getByText(/Edited Scripts\/KartController\.cs/).click();
  await page.getByText(/lines? added/).first().waitFor();
  await shot('timeline.png');

  await openProject('Twisted Lamp', 'Files');
  await page.locator('.filerow').filter({ hasText: 'shade.stl' }).click();
  await page.locator('canvas').first().waitFor();
  await page.waitForTimeout(1500);
  await shot('files.png');
} finally {
  await browser?.close();
  srv.kill();
  rmSync(tmp, { recursive: true, force: true });
}
