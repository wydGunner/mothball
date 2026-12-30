// The project settings dialog, and filling it in from a .toc or .3mf.
import { useEffect, useState } from 'react';
import {
  LuPlus, LuTrash2 } from 'react-icons/lu';
import { call, type Project } from '../ipc';
import { Modal, TagInput, useAction, useLoad, useToast } from '../components/common';
import { cx } from '../format';
import { Retention } from './History';
import type { ProjectCtx } from './Project';
import { splitKey, typeKeyOf, withType, useTypes } from '../types';
import { TypeSelect } from '../components/TypeSelect';
import { moduleFor } from './typeFields';

export function EditProjectDialog({ ctx, initialTab, onClose }: { ctx: ProjectCtx; initialTab: 'general' | 'details' | 'files'; onClose: () => void }) {
  const p = ctx.project;
  const act = useAction();
  const toast = useToast();
  const [tab, setTab] = useState(initialTab);
  const [f, setF] = useState({ name: p.name, description: p.description, icon: p.icon, status: p.status, category: p.category, progress: p.progress, tags: p.tags, ignoreGlobs: p.ignoreGlobs, group: p.group || '' });
  const [module, setModule] = useState<Record<string, any>>(p.module || {});
  const [customStatus, setCustomStatus] = useState('');
  const statuses = useLoad(() => call<{ name: string }[]>('projects.statuses'), []);
  const policy = useLoad(() => call<any>('versions.policy', { projectId: p.id }), [p.id]);
  const stats = useLoad(() => call<any>('versions.stats', { projectId: p.id }), [p.id]);
  const [pol, setPol] = useState<any>(null);
  useEffect(() => { if (policy.data && !pol) setPol(policy.data); }, [policy.data, pol]);
  useTypes();
  const ekey = typeKeyOf(f.category, module);
  const mod = moduleFor(ekey);

  const save = async () => {
    const r = await act(() => call<Project>('projects.update', { id: p.id, patch: { ...f, status: customStatus.trim() || f.status, module: { ...module, printLog: undefined /* has its own commands, see Prints.tsx */ } } }));
    if (!r) return;
    if (pol) await act(() => call('versions.setPolicy', { projectId: p.id, policy: pol }));
    toast('Project saved', 'success');
    await ctx.reload();
    ctx.nav.refreshProjects();
    if (f.ignoreGlobs !== p.ignoreGlobs || f.category !== p.category) ctx.scan(true);
    onClose();
  };

  return (
    <Modal wide title={`Edit “${p.name}”`} onClose={onClose} footer={<><button className="btn" onClick={onClose}>Cancel</button><button className="btn primary" onClick={save}>Save</button></>}>
      <div className="seg" style={{ marginBottom: 16 }}>
        <button className={cx(tab === 'general' && 'on')} onClick={() => setTab('general')}>General</button>
        <button className={cx(tab === 'details' && 'on')} onClick={() => setTab('details')}>{mod ? mod.title : 'Details'}</button>
        <button className={cx(tab === 'files' && 'on')} onClick={() => setTab('files')}>Files & versions</button>
      </div>

      {tab === 'general' && <>
        <div className="grid2">
          <div className="field"><label>Name</label><input className="input" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} /></div>
          <div className="field"><label>Icon (an emoji, optional)</label><input className="input" maxLength={4} value={f.icon} onChange={(e) => setF({ ...f, icon: e.target.value })} placeholder="🛠" /></div>
        </div>
        <div className="field"><label>Description</label><textarea className="input" rows={3} value={f.description} onChange={(e) => setF({ ...f, description: e.target.value })} placeholder="What is this project and why does it exist?" /></div>
        <div className="grid3">
          <div className="field"><label>Status</label>
            <select className="input" value={f.status} onChange={(e) => setF({ ...f, status: e.target.value })}>{[...new Set([...(statuses.data || []).map((s) => s.name), f.status])].map((s) => <option key={s}>{s}</option>)}</select>
          </div>
          <div className="field"><label>…or a custom status</label><input className="input" value={customStatus} onChange={(e) => setCustomStatus(e.target.value)} placeholder="e.g. Waiting on parts" /></div>
          <div className="field"><label>Project type</label>
            <TypeSelect value={ekey} keep={typeKeyOf(p.category, p.module)} onChange={(k) => { setF({ ...f, category: splitKey(k).category }); setModule(withType(module, k)); }} />
          </div>
        </div>
        <div className="field"><label>Progress: {f.progress}%</label><input type="range" min={0} max={100} step={5} value={f.progress} onChange={(e) => setF({ ...f, progress: Number(e.target.value) })} /></div>
        <div className="grid2">
          <div className="field"><label>Group</label>
            <input className="input" list="pv-groups" value={f.group} maxLength={60} placeholder="e.g. MW2 mods (optional)" onChange={(e) => setF({ ...f, group: e.target.value })} />
            <datalist id="pv-groups">{[...new Set(ctx.nav.projects.map((x) => x.group).filter(Boolean))].map((g) => <option key={g} value={g} />)}</datalist>
          </div>
          <div className="field"><label>Tags</label><TagInput value={f.tags} onChange={(tags) => setF({ ...f, tags })} /></div>
        </div>
      </>}

      {tab === 'details' && <>
        {f.category === '3d-printing' && <FillFrom3mf projectId={p.id} module={module} onFill={setModule} />}
        {f.category === 'addon' && (ekey === 'addon:wow' || ekey === 'addon') && <FillFromToc projectId={p.id} module={module} onFill={(m) => setModule({ ...m, subtype: 'wow' })} />}
        {mod ? <>
          <div className="grid2">
            {(mod?.fields || []).filter((x) => !x.multiline).map((x) => (
              <div className="field" key={x.key}><label>{x.label}</label>
                {x.options
                  ? <select className="input" value={module[x.key] || ''} onChange={(e) => setModule({ ...module, [x.key]: e.target.value })}>{x.options.map((o) => <option key={o} value={o}>{o ? o.replace(/_/g, ' ').toLowerCase() : '-'}</option>)}</select>
                  : <input className="input" value={module[x.key] || ''} placeholder={x.placeholder} onChange={(e) => setModule({ ...module, [x.key]: e.target.value })} />}
              </div>
            ))}
          </div>
          {(mod?.fields || []).filter((x) => x.multiline).map((x) => (
            <div className="field" key={x.key}><label>{x.label}</label><textarea className="input" rows={3} value={module[x.key] || ''} placeholder={x.placeholder} onChange={(e) => setModule({ ...module, [x.key]: e.target.value })} /></div>
          ))}
        </> : <p className="muted small">This project type has no special fields. Use custom fields below, or change the project type under General.</p>}
        <CustomFields value={module.custom || {}} onChange={(custom) => setModule({ ...module, custom })} />
      </>}

      {tab === 'files' && <>
        <h3 style={{ marginBottom: 6 }}>Keep earlier versions of files</h3>
        <p className="small muted" style={{ marginTop: 0 }}>Mothball stores a copy whenever a file changes, so you can compare versions and roll back, even without Git. Identical content is only stored once.</p>
        {pol && <>
          <label className="row small" style={{ marginBottom: 6 }}><input type="checkbox" checked={pol.text} onChange={(e) => setPol({ ...pol, text: e.target.checked })} /> Code, config and text files up to <input className="input" type="number" min={0.1} step={0.5} style={{ width: 70, padding: '2px 6px' }} value={pol.textMaxMb} onChange={(e) => setPol({ ...pol, textMaxMb: Number(e.target.value) })} /> MB</label>
          {pol.keyExts.length > 0 && <label className="row small" style={{ marginBottom: 6 }}><input type="checkbox" checked={pol.keyFiles} onChange={(e) => setPol({ ...pol, keyFiles: e.target.checked })} /> Project files ({pol.keyExts.map((x: string) => '.' + x).join(', ')}) up to <input className="input" type="number" min={1} step={10} style={{ width: 80, padding: '2px 6px' }} value={pol.keyMaxMb} onChange={(e) => setPol({ ...pol, keyMaxMb: Number(e.target.value) })} /> MB</label>}
          <p className="small dim">Any file can also be saved by hand from its History panel.</p>
        </>}
        <div style={{ margin: '10px 0' }}><Retention projectId={p.id} onDone={() => stats.reload()} /></div>
        <h3 style={{ margin: '16px 0 6px' }}>Folders and file types to skip</h3>
        <p className="small dim" style={{ marginTop: 0 }}>One per line: <code>Library/</code> (folder anywhere), <code>/demos/</code> (that folder at the top only), <code>Assets/Generated/</code> (folder path), <code>*.tmp</code>, or a file name. .git and node_modules are always skipped.</p>
        <textarea className="input code" rows={5} value={f.ignoreGlobs} onChange={(e) => setF({ ...f, ignoreGlobs: e.target.value })} />
      </>}
    </Modal>
  );
}

/** Fills empty print fields from what a .3mf in the project says (only empty fields; nothing is saved until Save). */
/** Fills addon details from a WoW .toc file. */
function FillFromToc({ projectId, module, onFill }: { projectId: string; module: Record<string, any>; onFill: (m: Record<string, any>) => void }) {
  const files = useLoad(() => call<any[]>('files.list', { projectId, exts: ['toc'], limit: 50 }), [projectId]);
  const [pick, setPick] = useState('');
  const [msg, setMsg] = useState('');
  const act = useAction();
  if (!files.data?.length) return null;
  const fill = async () => {
    const d: any = await act(() => call('symbols.toc', { fileId: pick || files.data![0].id }));
    if (!d) return;
    const fl = d.fields || {};
    const clean = (x?: string) => (x || '').replace(/\|c[0-9a-fA-F]{8}|\|r/g, '');
    const found: Record<string, string> = {
      game: d.gameVersions.length ? `World of Warcraft (${d.gameVersions.map((v: string) => (Number(v.split('.')[0]) >= 11 ? 'Retail' : 'Classic')).filter((x: string, i: number, a: string[]) => a.indexOf(x) === i).join(', ')})` : '',
      interface: fl.Interface || '',
      addonVersion: clean(fl.Version),
      savedVariables: [fl.SavedVariables, fl.SavedVariablesPerCharacter].filter(Boolean).join(', '),
      dependencies: [fl.RequiredDeps || fl.Dependencies, fl.OptionalDeps && `Optional: ${fl.OptionalDeps}`, fl['X-Embeds'] && `Embeds: ${fl['X-Embeds']}`].filter(Boolean).join('\n'),
      pageUrl: fl['X-Website'] || fl['X-Curse-Project-ID'] && `https://www.curseforge.com/projects/${fl['X-Curse-Project-ID']}` || '',
    };
    const next = { ...module };
    const filled: string[] = [];
    for (const [k, v] of Object.entries(found)) if (v && !String(next[k] || '').trim()) { next[k] = v; filled.push(k); }
    onFill(next);
    setMsg(filled.length ? `Filled ${filled.length} empty field(s). Check them, then Save.` : 'Nothing new: every field the .toc has is already filled in.');
  };
  return (
    <div className="alert info" style={{ marginBottom: 12 }}>
      <div className="grow">
        <div className="row" style={{ flexWrap: 'wrap' }}>
          <span>Fill empty fields from</span>
          <select className="input" style={{ width: 'auto', maxWidth: 320 }} value={pick || files.data[0].id} onChange={(e) => setPick(e.target.value)}>{files.data.map((x) => <option key={x.id} value={x.id}>{x.path}</option>)}</select>
          <button className="btn sm" onClick={fill}>Fill</button>
        </div>
        {msg && <div className="small" style={{ marginTop: 4 }}>{msg}</div>}
      </div>
    </div>
  );
}

function FillFrom3mf({ projectId, module, onFill }: { projectId: string; module: Record<string, any>; onFill: (m: Record<string, any>) => void }) {
  const files = useLoad(() => call<any[]>('files.list', { projectId, exts: ['3mf'], limit: 200 }), [projectId]);
  const [pick, setPick] = useState('');
  const [msg, setMsg] = useState('');
  const act = useAction();
  if (!files.data?.length) return null;
  const fill = async () => {
    const id = pick || files.data![0].id;
    const d: any = await act(() => call('files.threemfInfo', { id }));
    if (!d) return;
    const s = d.settings || {};
    const fil: any[] = s.filaments || [];
    const plates: any[] = d.plates || [];
    const secs = plates.reduce((a, p) => a + (p.printSeconds || 0), 0);
    const grams = plates.reduce((a, p) => a + (p.weightG || 0), 0);
    const found: Record<string, string> = {
      material: [...new Set(fil.map((x) => x.type).filter(Boolean))].join(', '),
      filamentColor: fil.map((x) => x.color).filter(Boolean).join(', '),
      filamentGrams: grams ? grams.toFixed(1) : '',
      printTime: secs ? `${Math.floor(secs / 3600)}h ${Math.round((secs % 3600) / 60)}m` : '',
      printer: s.printerModel || s.printer || '',
      nozzle: s.nozzle ? `${s.nozzle} mm` : '',
      layerHeight: s.layerHeight ? `${s.layerHeight} mm` : '',
      slicer: d.application || '',
      slicerProfile: s.process || '',
    };
    const next = { ...module };
    const filled: string[] = [];
    for (const [k, v] of Object.entries(found)) if (v && !String(next[k] || '').trim()) { next[k] = v; filled.push(k); }
    onFill(next);
    setMsg(filled.length ? `Filled ${filled.length} empty field(s). Check them, then Save.` : 'Nothing new: every field the .3mf has is already filled in.');
  };
  return (
    <div className="alert info" style={{ marginBottom: 12 }}>
      <div className="grow">
        <div className="row" style={{ flexWrap: 'wrap' }}>
          <span>Fill empty fields from</span>
          <select className="input" style={{ width: 'auto', maxWidth: 320 }} value={pick || files.data[0].id} onChange={(e) => setPick(e.target.value)}>{files.data.map((x) => <option key={x.id} value={x.id}>{x.path}</option>)}</select>
          <button className="btn sm" onClick={fill}>Fill</button>
        </div>
        {msg && <div className="small" style={{ marginTop: 4 }}>{msg}</div>}
      </div>
    </div>
  );
}

export function CustomFields({ value, onChange, compact }: { value: Record<string, string>; onChange: (v: Record<string, string>) => void; compact?: boolean }) {
  const [k, setK] = useState('');
  const [v, setV] = useState('');
  return (
    <div style={{ marginTop: compact ? 0 : 14 }}>
      <h3 style={{ marginBottom: 8 }}>Custom fields</h3>
      {Object.entries(value).map(([key, val]) => (
        <div key={key} className="row" style={{ marginBottom: 6 }}>
          <span className="small" style={{ width: 140, color: 'var(--fg2)' }}>{key}</span>
          <input className="input" value={val} onChange={(e) => onChange({ ...value, [key]: e.target.value })} />
          <button className="btn ghost sm icon" title="Remove" onClick={() => { const n = { ...value }; delete n[key]; onChange(n); }}><LuTrash2 /></button>
        </div>
      ))}
      <div className="row">
        <input className="input" style={{ width: 140 }} placeholder="Field" value={k} onChange={(e) => setK(e.target.value)} />
        <input className="input" placeholder="Value" value={v} onChange={(e) => setV(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && k.trim()) { onChange({ ...value, [k.trim()]: v }); setK(''); setV(''); } }} />
        <button className="btn" disabled={!k.trim()} onClick={() => { onChange({ ...value, [k.trim()]: v }); setK(''); setV(''); }}><LuPlus /> Add</button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- what's inside / .toc

/** WoW color codes (|cffrrggbb … |r) and texture tags out of .toc text. */
export const tocText = (x?: string) => (x || '').replace(/\|c[0-9a-fA-F]{8}|\|r|\|T[^|]*\|t/g, '').trim();

/** Groups with each extension counted once (some types put .png in two groups). */
