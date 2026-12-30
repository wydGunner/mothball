// The panel beside the file list: preview, documentation, history.
import { Fragment, useEffect, useRef, useState } from 'react';
import type { TextSel } from '../../editor/api';
import { ModelViewer } from '../components/ModelViewer';
import { useFileActions } from '../fileActions';
import {
  LuChevronRight, LuChevronDown, LuSearch, LuExternalLink, LuFolderSearch, LuCopy, LuTriangleAlert,
  LuEye, LuCode, LuTextSelect, LuTrash2, LuArchiveRestore, LuEllipsis, LuPencil, LuLink2, LuX, LuHistory, LuGitCommitHorizontal, LuCopyCheck, LuPlus } from 'react-icons/lu';
import { call, isTauri, openPath, revealPath, type FileDetail, type FileDocs, type VFile } from '../ipc';
import { Empty, KindIcon, Markdown, SaveState, TagInput, useAction, useAutosave, useContextMenu, useLoad, useToast } from '../components/common';
import { ago, bytes, cx, dateTime } from '../format';
import { LinkPicker, LinkList } from './Links';
import { CustomFields } from './EditProject';
import { VersionsPanel, FileTimeline, CompareDialog, RevealButton } from './Versions';
import { ChangeDiff, type CompareReq } from './Timeline';
import { DiffView } from './Git';
import type { ProjectCtx } from './Project';
import { WhyNote } from '../components/WhyNote';
import { SCRIPT_EXTS } from './FileEditor';

const EDITABLE_EXTS = new Set(['md', 'markdown', 'txt', 'csv', 'log', 'gcode', 'scad', 'meta', 'asmdef', 'gitignore', 'env', 'tscn', 'tres', 'kicad_sch', 'kicad_pro', 'svg', 'shader', 'hlsl', 'glsl']);
export const canEdit = (f: VFile) => f.state === 'present' && f.size <= 8 * 1024 * 1024 && (f.kind === 'code' || f.kind === 'config' || EDITABLE_EXTS.has(f.ext) || (f.ext === '' && f.size < 1024 * 1024));

export function FileDetailPanel({ fileId, ctx, onChanged, onEdit, highlightVersion }: { fileId: string; ctx: ProjectCtx; onChanged: () => void; onEdit: () => void; highlightVersion?: string }) {
  const menu = useContextMenu();
  const fileActions = useFileActions();
  const d = useLoad(() => call<FileDetail>('files.get', { id: fileId }), [fileId, ctx.scanTick]);
  const [docs, setDocs] = useState<FileDocs | null>(null);
  const [tags, setTags] = useState<string[]>([]);
  const [mode, setMode] = useState<'view' | 'edit'>('view');
  const [linking, setLinking] = useState(false);
  // empty sections stay out of the way until asked for
  const [show, setShow] = useState({ warn: false, tags: false, custom: false });
  const act = useAction();
  const toast = useToast();
  const docsRef = useRef<{ docs: FileDocs | null; tags: string[] }>({ docs: null, tags: [] });
  docsRef.current = { docs, tags };

  useEffect(() => {
    if (d.data && !docs) {
      setDocs(d.data.docs);
      setTags(d.data.tags);
    }
  }, [d.data, docs]);

  const save = useAutosave(async () => {
    const { docs, tags } = docsRef.current;
    if (!docs) return;
    await call('files.saveDocs', { id: fileId, docs: { ...docs, tags } });
    onChanged();
    d.reload();
  });
  const upd = (p: Partial<FileDocs>) => { setDocs((x) => ({ ...(x as FileDocs), ...p })); save.schedule(); };

  if (d.error) return <Empty icon={<LuTriangleAlert />} title="Cannot load file">{d.error}</Empty>;
  if (!d.data || !docs) return <div className="doc muted">Loading…</div>;
  const f = d.data;

  return (
    <div className="doc">
      <div className="row" style={{ alignItems: 'flex-start' }}>
        <KindIcon kind={f.kind} />
        <div className="grow" style={{ minWidth: 0 }}>
          <h2 style={{ wordBreak: 'break-all' }}>{f.name}</h2>
          {f.path.includes('/') ? <div className="small dim mono" style={{ wordBreak: 'break-all' }}>{f.path}</div> : <div className="small dim">In the project root</div>}
        </div>
        <SaveState state={save.state} />
        {canEdit(f) && <button className="btn primary sm" onClick={onEdit} title="Edit this file in Mothball"><LuCode /> Edit file</button>}
        {isTauri && f.state === 'present' && <>
          <button className="btn sm" onClick={() => act(() => openPath(f.absPath))}><LuExternalLink /> Open</button>
          <button className="btn sm icon" title="Show in Explorer" onClick={() => act(() => revealPath(f.absPath))}><LuFolderSearch /></button>
        </>}
        <button className="btn sm icon" title="More actions (rename, delete, copy path…)" onClick={(e) => {
          const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
          menu({ clientX: r.right - 200, clientY: r.bottom + 4, preventDefault() {} }, fileActions.menuItems(
            { id: f.id, name: f.name, path: f.path, absPath: f.absPath, projectId: f.projectId, state: f.state, editable: canEdit(f) },
            { onEdit, onChanged: () => { d.reload(); onChanged(); } }));
        }}><LuEllipsis /></button>
      </div>

      {f.state === 'deleted' && <div className="alert bad"><LuTrash2 /><div className="grow">You deleted this file in Mothball (it went to the Recycle Bin). Its notes and history are kept.</div>
        <button className="btn sm" onClick={async () => { if (await fileActions.restore({ id: f.id, name: f.name, path: f.path, projectId: f.projectId, state: f.state })) { d.reload(); onChanged(); } }}><LuArchiveRestore /> Restore</button></div>}
      {f.state === 'missing' && <div className="alert bad"><LuTriangleAlert /><div>This file is no longer on disk. Its documentation is kept; if the file returns (same path, or identical content elsewhere), it is re-attached.</div></div>}
      {f.docs.fileChangedSinceDoc && f.state === 'present' && (
        <div className="alert warn"><LuTriangleAlert /><div className="grow">The file's content changed after this documentation was last written. Check that the notes still apply.</div>
          <button className="btn sm" onClick={() => { save.schedule(); setTimeout(save.flush, 0); }}>Notes still accurate</button></div>
      )}
      {docs.warnings && !show.warn && <div className="alert warn"><LuTriangleAlert /><div className="grow" style={{ whiteSpace: 'pre-wrap' }}>{docs.warnings}</div><button className="btn ghost sm icon" title="Edit warning" onClick={() => setShow((x) => ({ ...x, warn: true }))}><LuPencil /></button></div>}
      {f.duplicates.length > 0 && <div className="alert info"><LuCopyCheck /><div>Identical content: {f.duplicates.map((x) => <a key={x.id} href="#" onClick={(e) => { e.preventDefault(); ctx.openFile(x.id); }} className="mono" style={{ marginRight: 8 }}>{x.path}</a>)}</div></div>}

      <div className="field" style={{ margin: 0 }}>
        <label>What this file does</label>
        <input className="input" value={docs.purpose} placeholder="One line, e.g. Handles weapon-specific tuning and behavior" onChange={(e) => upd({ purpose: e.target.value })} onBlur={save.flush} />
      </div>

      {(docs.notes || mode === 'edit') && (
        <div>
          <div className="row" style={{ marginBottom: 6 }}>
            <h3 className="grow">Notes</h3>
            {mode === 'edit'
              ? <button className="btn sm" onClick={() => { save.flush(); setMode('view'); }}><LuEye /> Done</button>
              : <button className="btn ghost sm" onClick={() => setMode('edit')}><LuPencil /> Edit</button>}
          </div>
          {mode === 'edit'
            ? <textarea className="input code" rows={8} autoFocus value={docs.notes} onChange={(e) => upd({ notes: e.target.value })} onBlur={save.flush}
                placeholder={'How it works, what depends on it, gotchas, how to test it (Markdown).\nLink with [[Note title]], [[file:path/to/other.file]] or [[task:Bug title]].'} />
            : <Markdown text={docs.notes} onInternalLink={(k, t) => resolveInternal(ctx, k, t, toast)} />}
        </div>
      )}

      {show.warn && (
        <div className="field" style={{ margin: 0 }}><label>Important warning</label><textarea className="input" rows={2} autoFocus={show.warn} value={docs.warnings} onChange={(e) => upd({ warnings: e.target.value })} onBlur={() => { save.flush(); if (!docs.warnings) setShow((x) => ({ ...x, warn: false })); }} placeholder="e.g. Never edit while the server is running" /></div>
      )}

      {(tags.length > 0 || show.tags) && (
        <div className="row" style={{ alignItems: 'center' }}><span className="small dim" style={{ width: 60 }}>Tags</span><div className="grow"><TagInput value={tags} onChange={(t) => { setTags(t); save.schedule(); }} /></div></div>
      )}

      {f.links.length > 0 && (
        <div>
          <div className="row" style={{ marginBottom: 6 }}><h3 className="grow"><LuLink2 /> Related</h3><button className="btn ghost sm" onClick={() => setLinking(true)}><LuPlus /> Link</button></div>
          <LinkList links={f.links} ctx={ctx} onRemoved={d.reload} />
        </div>
      )}

      {(Object.keys(docs.custom || {}).length > 0 || show.custom) && <CustomFields value={docs.custom || {}} onChange={(custom) => upd({ custom })} compact />}

      {(() => {
        const add = [
          !docs.notes && mode !== 'edit' && { label: 'Notes', on: () => setMode('edit') },
          !docs.warnings && !show.warn && { label: 'Warning', on: () => setShow((x) => ({ ...x, warn: true })) },
          !tags.length && !show.tags && { label: 'Tags', on: () => setShow((x) => ({ ...x, tags: true })) },
          { label: f.links.length ? 'Another link' : 'Link to a file, note or bug', on: () => setLinking(true) },
          !Object.keys(docs.custom || {}).length && !show.custom && { label: 'Custom field', on: () => setShow((x) => ({ ...x, custom: true })) },
        ].filter(Boolean) as { label: string; on: () => void }[];
        return add.length > 0 && <div className="addrow">{add.map((x) => <button key={x.label} className="chip" onClick={x.on}><LuPlus /> {x.label}</button>)}</div>;
      })()}

      {f.ext === 'toc' && f.state === 'present' && <TocInfo f={f} ctx={ctx} />}
      {SCRIPT_EXTS.has(f.ext) && f.state === 'present' && <ScriptOutline f={f} ctx={ctx} />}

      <FilePreview f={f} ctx={ctx} />

      <div className="docsec">
        <h3>Details</h3>
        <div className="kv">
          <span>Type</span><span>{f.kind}{f.ext ? ` (.${f.ext})` : ''} · {bytes(f.size)}</span>
          {f.meshDimensionsMm && <><span>Mesh bounds</span><span>{f.meshDimensionsMm.join(' × ')} mm</span></>}
          <span>Modified</span><span>{dateTime(f.mtime)}</span>
          <span>First indexed</span><span>{dateTime(f.firstSeen)}</span>
          <span>SHA-256</span><span className="mono small" title={f.sha256 || ''} style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', wordBreak: 'normal' }}>{f.sha256 || '-'}</span>
        </div>
      </div>

      <FileHistory f={f} ctx={ctx} highlight={highlightVersion} />
      {linking && <LinkPicker ctx={ctx} from={{ type: 'file', id: f.id }} onClose={() => setLinking(false)} onLinked={d.reload} />}
    </div>
  );
}

export async function resolveInternal(ctx: ProjectCtx, kind: 'note' | 'file' | 'task', target: string, toast: (s: string, k?: any) => void) {
  try {
    if (kind === 'file') {
      const r = await call<VFile[]>('files.list', { projectId: ctx.project.id, query: target, limit: 50 });
      const exact = r.find((f) => f.path.toLowerCase() === target.toLowerCase()) || r.find((f) => f.name.toLowerCase() === target.toLowerCase()) || r[0];
      if (exact) return ctx.openFile(exact.id);
    } else if (kind === 'note') {
      const notes = await call<any[]>('notes.tree', { projectId: ctx.project.id });
      const n = notes.find((x) => x.title.toLowerCase() === target.toLowerCase());
      if (n) return ctx.openNote(n.id);
    } else {
      const tasks = await call<any[]>('tasks.list', { projectId: ctx.project.id });
      const t = tasks.find((x) => x.title.toLowerCase() === target.toLowerCase());
      if (t) return ctx.openTask(t.id);
    }
    toast(`No ${kind} named “${target}” in this project`, 'error');
  } catch (e: any) { toast(e.message, 'error'); }
}

const wowText = (s: string) => (s || '').replace(/\|c[0-9a-fA-F]{8}|\|r/g, '');
const wowFlavor = (v: string) => { const major = Number(v.split('.')[0]); return major >= 11 ? 'Retail' : major === 1 ? 'Classic Era' : 'Classic'; };

/** A WoW addon .toc: its details, the files it loads (missing ones flagged), and Lua/XML files nothing loads. */
function TocInfo({ f, ctx }: { f: FileDetail; ctx: ProjectCtx }) {
  const info = useLoad(() => call<any>('symbols.toc', { fileId: f.id }), [f.id, f.sha256]);
  const [open, setOpen] = useState(true);
  const go = (fileId: string) => ctx.nav.go({ view: 'project', id: ctx.project.id, tab: 'files', focus: { type: 'file', id: fileId, action: 'reveal', nonce: Date.now() } });
  if (info.error) return <div className="docsec"><h3>Addon</h3><div className="small muted">{info.error}</div></div>;
  const d = info.data;
  if (!d) return null;
  const fl = d.fields || {};
  const missing = d.files.filter((x: any) => x.status === 'missing');
  const rows: [string, string][] = ([
    ['Title', wowText(fl.Title)], ['Version', fl.Version], ['Game version', d.gameVersions.map((v: string) => `${v} (${wowFlavor(v)})`).join(', ')],
    ['Author', fl.Author], ['Notes', wowText(fl.Notes)], ['Saved variables', [fl.SavedVariables, fl.SavedVariablesPerCharacter && `${fl.SavedVariablesPerCharacter} (per character)`].filter(Boolean).join(', ')],
    ['Requires', fl.RequiredDeps || fl.Dependencies || fl.Dep], ['Optional', fl.OptionalDeps], ['Embedded libraries', fl['X-Embeds']],
  ] as [string, string | undefined][]).filter(([, v]) => v) as [string, string][];
  return (
    <div className="docsec">
      <h3 style={{ cursor: 'pointer' }} onClick={() => setOpen(!open)}>{open ? <LuChevronDown /> : <LuChevronRight />} Addon <span className="small dim" style={{ fontWeight: 400 }}>{d.files.length} file{d.files.length === 1 ? '' : 's'} in load order{missing.length ? ` · ${missing.length} missing` : ''}</span></h3>
      {open && <>
        {rows.length > 0 && <div className="kv" style={{ marginBottom: 10 }}>{rows.map(([k, v]) => <Fragment key={k}><span>{k}</span><span>{v}</span></Fragment>)}</div>}
        {missing.length > 0 && <div className="alert bad small" style={{ marginBottom: 8 }}><LuTriangleAlert /> {missing.length === 1 ? 'A file this .toc loads doesn’t exist' : `${missing.length} files this .toc loads don’t exist`}. The game will show a load error.</div>}
        <div className="toclist">
          {d.files.map((x: any, i: number) => (
            <div key={i} className={cx('tocrow', x.status)}>
              <span className="dim small">{i + 1}</span>
              {x.fileId ? <button className="linklike mono" onClick={() => go(x.fileId)} title={`Line ${x.line} of the .toc`}>{x.entry}</button> : <span className="mono">{x.entry}</span>}
              {x.status === 'missing' && <span className="badge bad">missing</span>}
              {x.status === 'variable' && <span className="badge" title="Contains a [variable] the game fills in, so it isn't checked">not checked</span>}
            </div>
          ))}
        </div>
        {d.notLoaded.length > 0 && <div className="small muted" style={{ marginTop: 8 }}>
          Not loaded by this .toc (or any XML it loads): {d.notLoaded.slice(0, 12).map((x: any, i: number) => <Fragment key={x.fileId}>{i > 0 && ', '}<button className="linklike mono" onClick={() => go(x.fileId)}>{x.path}</button></Fragment>)}{d.notLoaded.length > 12 ? ` and ${d.notLoaded.length - 12} more` : ''}
        </div>}
      </>}
    </div>
  );
}

/** Functions defined in a script, its #includes, and where each function is used. */
function ScriptOutline({ f, ctx }: { f: FileDetail; ctx: ProjectCtx }) {
  const syms = useLoad(() => call<any[]>('symbols.inFile', { fileId: f.id }), [f.id, f.sha256]);
  const [open, setOpen] = useState(true);
  const [q, setQ] = useState('');
  const [refs, setRefs] = useState<{ name: string; items: any[] | null } | null>(null);
  const go = (fileId: string, line?: number) => ctx.nav.go({ view: 'project', id: ctx.project.id, tab: 'files', focus: { type: 'file', id: fileId, action: line ? 'edit' : 'reveal', line, nonce: Date.now() } });
  const fns = (syms.data || []).filter((s) => s.kind === 'function' && (!q || s.name.toLowerCase().includes(q.toLowerCase())));
  const incs = (syms.data || []).filter((s) => s.kind === 'include');
  const showRefs = async (name: string) => {
    setRefs({ name, items: null });
    try { setRefs({ name, items: await call<any[]>('symbols.references', { projectId: ctx.project.id, name }) }); } catch { setRefs({ name, items: [] }); }
  };
  return (
    <div className="docsec">
      <h3 style={{ cursor: 'pointer' }} onClick={() => setOpen(!open)}>{open ? <LuChevronDown /> : <LuChevronRight />} Functions <span className="small dim" style={{ fontWeight: 400 }}>{syms.data ? `${(syms.data || []).filter((s) => s.kind === 'function').length} defined${incs.length ? ` · ${incs.length} include${incs.length === 1 ? '' : 's'}` : ''}` : ''}</span></h3>
      {open && (syms.error ? <div className="small muted">{syms.error}</div> : !syms.data ? <div className="small muted">Indexing…</div> : <>
        {incs.length > 0 && <div className="row wrap small" style={{ gap: 4, marginBottom: 8 }}>
          {incs.map((i) => i.targetId
            ? <button key={i.line} className="chip" title={`Line ${i.line}: open ${i.targetPath}`} onClick={() => go(i.targetId)}>#{i.signature.replace(/^#\w+\s*/, '')}</button>
            : <span key={i.line} className="chip" style={{ opacity: 0.6 }} title="Not in this project (engine or another mod)">#{i.signature.replace(/^#\w+\s*/, '')}</span>)}
        </div>}
        {(syms.data || []).some((s) => s.kind === 'function') ? <>
          {fns.length > 8 || q ? <div className="searchinput" style={{ width: '100%', marginBottom: 6 }}><LuSearch /><input className="input" placeholder="Filter functions…" value={q} onChange={(e) => setQ(e.target.value)} /></div> : null}
          <div className="symlist">
            {fns.map((s) => (
              <div key={s.line} className="symrow">
                <button className="symname mono" title={`Open in the editor at line ${s.line}`} onClick={() => go(f.id, s.line)}>{s.signature}</button>
                <span className="dim small">:{s.line}</span>
                <button className="btn ghost sm right" title="Where this function is called" onClick={() => showRefs(s.name)}>Uses</button>
              </div>
            ))}
            {!fns.length && <div className="small muted">No functions match.</div>}
          </div>
        </> : <div className="small muted">No function definitions in this file.</div>}
        {refs && <div className="refs">
          <div className="row small"><b className="grow">Calls to <span className="mono">{refs.name}</span></b><button className="btn ghost sm icon" onClick={() => setRefs(null)}><LuX /></button></div>
          {!refs.items ? <div className="small muted">Searching the project…</div> : !refs.items.length ? <div className="small muted">Not called anywhere in this project's scripts.</div>
            : refs.items.map((r, i) => <button key={i} className="refrow" onClick={() => go(r.fileId, r.line)}><span className="mono small">{r.path}:{r.line}</span><span className="mono small dim">{r.text}</span></button>)}
        </div>}
        <p className="small dim" style={{ marginBottom: 0 }}>In the editor, press F12 or Ctrl+click a function name to jump to where it's defined.</p>
      </>)}
    </div>
  );
}

const MODEL_EXTS = new Set(['stl', 'obj', '3mf']);

function FilePreview({ f, ctx }: { f: FileDetail; ctx: ProjectCtx }) {
  if (MODEL_EXTS.has(f.ext) && f.state === 'present') return <ModelPreview f={f} />;
  return <TextImagePreview f={f} ctx={ctx} />;
}

function ModelPreview({ f }: { f: FileDetail }) {
  const [open, setOpen] = useState(true);
  return (
    <>
      {f.ext === '3mf' && <PrintInfo f={f} />}
      <div className="docsec">
        <h3 style={{ cursor: 'pointer' }} onClick={() => setOpen(!open)}>{open ? <LuChevronDown /> : <LuChevronRight />} 3D preview</h3>
        {open && <ModelViewer key={f.id + f.sha256} fileId={f.id} size={f.size} auto={f.size <= 40 * 1024 * 1024} />}
      </div>
    </>
  );
}

const fmtDuration = (s: number) => { const h = Math.floor(s / 3600), m = Math.round((s % 3600) / 60); return h ? `${h} h ${m} min` : `${m} min`; };

/** What the slicer stored inside a .3mf — only fields the file actually has. */
function PrintInfo({ f }: { f: FileDetail }) {
  const info = useLoad(() => call<any>('files.threemfInfo', { id: f.id }), [f.id, f.sha256]);
  if (info.error) return <div className="docsec"><h3>Print settings</h3><div className="small muted">{info.error}</div></div>;
  if (!info.data) return <div className="docsec"><h3>Print settings</h3><div className="small muted">Reading the .3mf…</div></div>;
  const d = info.data, s = d.settings || {};
  const rows: [string, string | undefined][] = [
    ['Printer', s.printer || s.printerModel], ['Process', s.process], ['Layer height', s.layerHeight && `${s.layerHeight} mm${s.firstLayerHeight ? ` (first ${s.firstLayerHeight} mm)` : ''}`],
    ['Nozzle', s.nozzle && `${s.nozzle} mm`], ['Infill', s.infill && `${s.infill}${s.infillPattern ? ` · ${s.infillPattern}` : ''}`], ['Walls', s.walls],
    ['Supports', s.supports !== undefined ? (s.supports === '1' || s.supports === 'true' ? `on${s.supportType ? ` · ${s.supportType}` : ''}` : 'off') : undefined], ['Plate', s.bed], ['Brim', s.brim],
  ];
  const known = rows.filter(([, v]) => v);
  const plates = (d.plates || []).filter((p: any) => p.printSeconds || p.weightG);
  return (
    <div className="docsec">
      <h3>Print settings <span className="small dim" style={{ fontWeight: 400 }}>from the .3mf{d.source ? ` (${d.source})` : ''}</span></h3>
      <div className="printinfo">
        {d.thumbnail && <img className="pi-thumb" src={d.thumbnail} alt="Plate preview saved by the slicer" />}
        <div className="grow" style={{ minWidth: 0 }}>
          {(d.title || d.designer) && <div style={{ marginBottom: 6 }}>{d.title && <b>{d.title}</b>}{d.designer && <span className="small dim"> by {d.designer}</span>}</div>}
          {known.length > 0 ? <div className="kv">{known.map(([k, v]) => <Fragment key={k}><span>{k}</span><span>{v}</span></Fragment>)}</div>
            : <div className="small muted">No slicer settings are stored in this file.</div>}
          {s.filaments?.length > 0 && <div style={{ marginTop: 8 }}>
            <div className="small dim" style={{ marginBottom: 4 }}>Filaments</div>
            {s.filaments.map((x: any, i: number) => <div key={i} className="row small" style={{ gap: 6 }}><span className="swatch" style={{ background: /^#[0-9a-f]{6}/i.test(x.color) ? x.color.slice(0, 7) : 'transparent' }} /><span>{x.type}</span><span className="dim">{x.name}</span></div>)}
          </div>}
          {plates.length > 0 && <div style={{ marginTop: 8 }}>
            {plates.map((p: any, i: number) => <div key={i} className="small">Plate {p.index || i + 1}: {p.printSeconds ? fmtDuration(p.printSeconds) : ''}{p.weightG ? ` · ${p.weightG.toFixed(1)} g` : ''}</div>)}
          </div>}
          {!d.sliced && <div className="small dim" style={{ marginTop: 6 }}>Not sliced yet. Print time and filament use appear after slicing and saving the project.</div>}
          {d.description && <details style={{ marginTop: 6 }}><summary className="small">Model description</summary><div className="small" style={{ whiteSpace: 'pre-wrap', marginTop: 4 }}>{d.description}</div></details>}
        </div>
      </div>
    </div>
  );
}

/** Line/column (1-based) of a character offset in `text`. */
function lineCol(text: string, off: number) {
  const before = text.slice(0, off);
  const line = before.split('\n').length;
  return { line, col: off - (before.lastIndexOf('\n') + 1) + 1 };
}

/** Character offset inside `root` of a DOM position (the preview is one text node, but don't rely on it). */
function offsetIn(root: Node, node: Node, off: number) {
  const r = document.createRange();
  r.setStart(root, 0);
  r.setEnd(node, off);
  return r.toString().length;
}

function TextImagePreview({ f, ctx }: { f: FileDetail; ctx: ProjectCtx }) {
  const menu = useContextMenu();
  const pre = useRef<HTMLPreElement>(null);
  // Right-click in the preview: jump to the highlighted text (or the clicked line) in the editor, selected.
  const previewMenu = (e: React.MouseEvent, text: string) => {
    const root = pre.current;
    if (!root) return;
    const s = window.getSelection();
    let sel: TextSel | undefined;
    let picked = '';
    if (s && s.rangeCount && !s.isCollapsed && root.contains(s.getRangeAt(0).commonAncestorContainer)) {
      const r = s.getRangeAt(0);
      const a = offsetIn(root, r.startContainer, r.startOffset), b = offsetIn(root, r.endContainer, r.endOffset);
      const p = lineCol(text, a), q = lineCol(text, b);
      sel = { line: p.line, col: p.col, endLine: q.line, endCol: q.col };
      picked = s.toString();
    }
    let line = sel?.line;
    if (!line) {
      const doc = document as any;
      const c = doc.caretRangeFromPoint?.(e.clientX, e.clientY);
      const pos = c ? { node: c.startContainer, off: c.startOffset } : (() => { const p = doc.caretPositionFromPoint?.(e.clientX, e.clientY); return p ? { node: p.offsetNode, off: p.offset } : null; })();
      line = pos && root.contains(pos.node) ? lineCol(text, offsetIn(root, pos.node, pos.off)).line : 1;
    }
    const edit = () => ctx.nav.go({ view: 'project', id: ctx.project.id, tab: 'files', focus: { type: 'file', id: f.id, action: 'edit', line, sel, nonce: Date.now() } });
    const short = picked.length > 28 ? picked.slice(0, 26).trim() + '…' : picked.trim();
    menu(e, [
      ...(canEdit(f) ? [{ label: sel ? `Edit “${short.replace(/\s+/g, ' ')}” in the editor` : `Edit at line ${line}`, icon: <LuCode />, onClick: edit }] : []),
      { label: 'Copy', icon: <LuCopy />, hint: 'Ctrl+C', disabled: !picked, onClick: () => { navigator.clipboard.writeText(picked).catch(() => {}); } },
      { label: 'Select all', icon: <LuTextSelect />, hint: 'Ctrl+A', onClick: () => { const r = document.createRange(); r.selectNodeContents(root); s?.removeAllRanges(); s?.addRange(r); } },
    ]);
  };
  const [open, setOpen] = useState(() => f.kind !== 'image' && canEdit(f) && f.size <= 64 * 1024);
  const [content, setContent] = useState<{ text?: string; img?: string; binary?: boolean; truncated?: boolean; error?: string } | null>(null);
  useEffect(() => {
    if (!open || f.state !== 'present') return;
    setContent(null);
    if (f.kind === 'image' && f.ext !== 'psd' && f.ext !== 'tga' && f.ext !== 'exr' && f.ext !== 'hdr' && f.ext !== 'tif' && f.ext !== 'tiff') {
      call('files.image', { id: f.id }).then((r: any) => setContent({ img: `data:${r.mime};base64,${r.base64}` }), (e) => setContent({ error: e.message }));
    } else {
      call('files.preview', { id: f.id }).then((r: any) => setContent(r), (e) => setContent({ error: e.message }));
    }
  }, [open, f.id, f.mtime]);
  if (f.state !== 'present') return null;
  return (
    <div className="docsec">
      <h3 style={{ cursor: 'pointer' }} onClick={() => setOpen(!open)}>{open ? <LuChevronDown /> : <LuChevronRight />} Preview</h3>
      {open && (!content ? <div className="muted small">Loading…</div>
        : content.error ? <div className="muted small">{content.error}</div>
        : content.img ? <div className="preview img"><img src={content.img} alt={f.name} /></div>
        : content.binary ? <div className="muted small">Binary file, no preview. Use “Open” to view it in its application.</div>
        : <><pre className="preview" ref={pre} title={canEdit(f) ? 'Right-click to edit what you highlighted' : undefined} onContextMenu={(e) => previewMenu(e, content.text || '')}>{content.text}</pre>{content.truncated && <div className="small dim">Showing the first 256 KB.</div>}</>)}
    </div>
  );
}

function FileHistory({ f, ctx, highlight }: { f: FileDetail; ctx: ProjectCtx; highlight?: string }) {
  const [tab, setTab] = useState<'timeline' | 'versions' | 'changes' | 'git' | 'revisions'>(highlight ? 'versions' : 'timeline');
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (highlight === undefined) return;
    if (highlight) setTab('versions');
    setTimeout(() => box.current?.scrollIntoView({ block: 'start', behavior: 'smooth' }), 150);
  }, [highlight]);
  const git = useLoad(() => tab === 'git' ? call<any[]>('git.log', { projectId: ctx.project.id, path: f.path, limit: 50 }) : Promise.resolve([]), [tab, f.id]);
  const revs = useLoad(() => tab === 'revisions' ? call<any[]>('files.docRevisions', { id: f.id }) : Promise.resolve([]), [tab, f.id]);
  const [diff, setDiff] = useState<{ title: string; text: string } | null>(null);
  return (
    <div className="docsec" ref={box}>
      <div className="row" style={{ marginBottom: 8, flexWrap: 'wrap' }}>
        <h3 className="grow" style={{ whiteSpace: 'nowrap' }}><LuHistory /> History</h3>
        <div className="seg" style={{ flexWrap: 'wrap' }}>
          <button className={cx(tab === 'timeline' && 'on')} onClick={() => setTab('timeline')}>Timeline</button>
          <button className={cx(tab === 'versions' && 'on')} onClick={() => setTab('versions')}>Backups &amp; versions{f.versions ? ` (${f.versions})` : ''}</button>
          <button className={cx(tab === 'changes' && 'on')} onClick={() => setTab('changes')}>Activity</button>
          <button className={cx(tab === 'git' && 'on')} onClick={() => setTab('git')}>Git commits</button>
          <button className={cx(tab === 'revisions' && 'on')} onClick={() => setTab('revisions')}>Note edits</button>
        </div>
      </div>
      <p className="small dim" style={{ marginTop: 0 }}>
        {tab === 'timeline' && 'Everything known about this file, newest first. Each entry says where it came from; only entries with stored contents can be restored.'}
        {tab === 'versions' && 'Stored copies of this file. Compare any two, or roll back.'}
        {tab === 'changes' && 'When Mothball noticed the file being added, edited, moved or deleted.'}
        {tab === 'git' && 'Commits from the Git repository that touched this file (follows renames).'}
        {tab === 'revisions' && 'Earlier versions of this file’s documentation.'}
      </p>
      {tab === 'timeline' && <FileTimeline fileId={f.id} fileName={f.name} absPath={f.absPath} path={f.path} projectId={ctx.project.id} present={f.state === 'present'} refreshKey={`${f.sha256}-${f.versions}-${ctx.scanTick}`} onRestored={() => ctx.scan(true)} openFile={ctx.openFile} />}
      {tab === 'versions' && <VersionsPanel fileId={f.id} fileName={f.name} absPath={f.absPath} present={f.state === 'present'} highlight={highlight} refreshKey={`${f.sha256}-${f.versions}-${ctx.scanTick}`} onRestored={() => ctx.scan(true)} />}
      {tab === 'changes' && (f.events.length ? <ActivityList key={f.id} events={f.events} fileId={f.id} title={f.path} openFile={ctx.openFile} />
        : <div className="small muted">No changes since it was first indexed ({dateTime(f.firstSeen)}).</div>)}
      {tab === 'git' && (git.error ? <div className="small muted">{git.error}</div> : !git.data ? <div className="small muted">Loading…</div> : git.data.length === 0 ? <div className="small muted">No commits for this file (or the project is not a Git repository).</div> :
        git.data.map((c) => (
          <div key={c.hash} className="row small" style={{ padding: '4px 0', cursor: 'pointer' }} onClick={async () => { try { const r: any = await call('git.diff', { projectId: ctx.project.id, rev: c.hash, path: c.files.find((x: any) => x.path)?.path || f.path }); setDiff({ title: `${c.short}: ${c.subject}`, text: r.diff }); } catch (e: any) { setDiff({ title: 'Error', text: e.message }); } }}>
            <LuGitCommitHorizontal /><span className="mono dim">{c.short}</span><span className="grow">{c.subject}</span><span className="dim">{c.author} · {ago(c.time)}</span>
          </div>)))}
      {tab === 'revisions' && (!revs.data?.length ? <div className="small muted">No earlier revisions. (A revision is kept when documentation changes after 10+ minutes.)</div> :
        revs.data.map((r) => <details key={r.id} style={{ padding: '4px 0' }}><summary className="small">{dateTime(r.at)}: {r.purpose || <i>no purpose</i>}</summary><Markdown text={r.notes} /></details>))}
      {diff && <div style={{ marginTop: 8 }}><div className="row"><b className="small grow">{diff.title}</b><button className="btn ghost sm icon" onClick={() => setDiff(null)}><LuX /></button></div><DiffView text={diff.text} /></div>}
    </div>
  );
}

/** A file's activity; content changes (in Mothball or outside it) expand to their diff. */
function ActivityList({ events, fileId, title, openFile }: { events: FileDetail['events']; fileId: string; title: string; openFile: (id: string) => void }) {
  const [open, setOpen] = useState<number | null>(null); // collapsed until asked
  const [compare, setCompare] = useState<CompareReq | null>(null);
  const [notes, setNotes] = useState<Record<string, string>>({}); // saved here, shown before the file reloads
  return (
    <>
      {events.map((e, i) => (
        <div key={i} className="why-host" title={(notes[e.id] ?? e.note) ? `Why: ${notes[e.id] ?? e.note}` : undefined}>
          <WhyNote note={notes[e.id] ?? e.note} onSave={async (n) => { await call('files.setEventNote', { id: e.id, note: n }); setNotes((m) => ({ ...m, [e.id]: n })); }}>{(add) => (
          <div className="row small" style={{ padding: '3px 0' }}>
            <span className="pill" style={{ minWidth: 72, justifyContent: 'center' }}>{e.kind}</span>
            <span className="grow">{e.detail}</span>
            {e.id && add}
            {e.from && e.to && <RevealButton open={open === i} onClick={() => setOpen(open === i ? null : i)} />}
            {e.kind === 'modified' && !e.from && <span className="dim" title="What the file looked like before this change wasn’t stored, so the change can’t be shown. Later changes to text files will show.">no earlier copy</span>}
            <span className="dim" title={dateTime(e.at)}>{ago(e.at)}</span>
          </div>)}</WhyNote>
          {e.from && e.to && open === i && <ChangeDiff fileId={fileId} from={e.from} to={e.to} title={title} openFile={openFile} onCompare={setCompare} why={notes[e.id] ?? e.note} />}
        </div>
      ))}
      {compare && <CompareDialog fileId={compare.fileId} title={compare.title} old={compare.old} new={compare.new} why={compare.why} onClose={() => setCompare(null)} />}
    </>
  );
}
