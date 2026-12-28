// The Prints tab of a 3D printing project: every plate, what's done, what's left.
import { useEffect, useMemo, useRef, useState } from 'react';
import { LuPrinter, LuCheck, LuEllipsis, LuChevronDown, LuChevronRight, LuCircleCheck, LuCircleX, LuTrash2, LuPlus, LuArrowUpDown, LuBox } from 'react-icons/lu';
import { call } from '../ipc';
import { Dropdown, Empty, useAction, useContextMenu, useLoad } from '../components/common';
import { meshPicture } from '../components/ModelViewer';
import { ago, cx } from '../format';
import { ACTIVE, SpoolChip, fmtMin, usePrinters, type PrinterStatus, type Spool } from './Printers';
import type { ProjectCtx } from './Project';

interface Filament { type?: string; color?: string; grams?: number }
interface Plate {
  index: number; name?: string; objects?: { name: string; count: number }[]; filaments?: Filament[];
  sliced?: boolean; seconds?: number; grams?: number; want: number; done: number; skipped: boolean; lastAt?: number;
}
interface PrintFile { fileId: string; path: string; name: string; ext: string; size: number; plates: Plate[]; printer?: string; nozzle?: string; layerHeight?: string }
interface LogEntry { at?: number; date?: string; result: string; notes?: string; grams?: string; time?: string; filaments?: Spool[]; source?: string }
interface PrintList { files: PrintFile[]; loose: boolean; log: LogEntry[] }
interface Item extends Plate { file: PrintFile; key: string; title: string }

const hm = (sec: number) => fmtMin(Math.max(1, Math.round(sec / 60)));
const left = (i: { want: number; done: number }) => Math.max(0, i.want - i.done);
const grams = (g: number) => (g >= 1000 ? `${(g / 1000).toFixed(2)} kg` : `${Math.round(g)} g`);

// ---------------------------------------------------------------- pictures

const pictures = new Map<string, Promise<string | null>>();
function usePlatePicture(i: Item, seen: boolean): string | null | undefined {
  const [src, setSrc] = useState<string | null | undefined>(undefined);
  const key = `${i.key}:${i.file.size}`;
  useEffect(() => {
    if (!seen) return;
    let on = true;
    if (!pictures.has(key)) {
      const plate = i.file.ext === '3mf' ? call<string | null>('prints.picture', { fileId: i.file.fileId, plate: i.index }).catch(() => null) : Promise.resolve(null);
      // no picture from a slicer: draw the model itself, if it isn't huge
      pictures.set(key, plate.then((x) => x || (['stl', 'obj', '3mf'].includes(i.file.ext) && i.file.size < 60e6 && i.index === 0 ? meshPicture(i.file.fileId) : null)));
    }
    pictures.get(key)!.then((x) => { if (on) setSrc(x); });
    return () => { on = false; };
  }, [key, seen]);
  return src;
}

// ---------------------------------------------------------------- filament

const rgb = (h?: string) => { const m = /^#?([0-9a-f]{6})/i.exec(h || ''); return m ? [0, 2, 4].map((k) => parseInt(m[1].slice(k, k + 2), 16)) : null; };
/** Close enough to be the same spool: slicer colours are picked by eye. */
function sameFilament(want: Filament, sp: Spool): boolean {
  const a = rgb(want.color), b = rgb(sp.color);
  if (!a || !b) return false;
  const type = (t?: string) => (t || '').toUpperCase().split(/[\s-]/)[0];
  if (want.type && sp.type && type(want.type) !== type(sp.type)) return false;
  return Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]) < 48;
}
const online = (ps: PrinterStatus[] | null) => (ps || []).filter((p) => p.state === 'online' && p.spools?.length);
/** Printers that have every filament this plate needs loaded. */
const loadedOn = (fil: Filament[] | undefined, ps: PrinterStatus[] | null) => (fil?.length ? online(ps).filter((p) => fil.every((f) => p.spools!.some((s) => sameFilament(f, s)))) : []);
const Swatch = ({ f }: { f: Filament }) => <i className="swatch" style={{ background: f.color || 'var(--bg4)' }} title={[f.type, f.color, f.grams && `${f.grams} g`].filter(Boolean).join(' · ')} />;

// ---------------------------------------------------------------- one plate

function PlateCard({ i, many, printers, running, onChange, onOpen }: { i: Item; many: boolean; printers: PrinterStatus[] | null; running?: PrinterStatus; onChange: (patch: Partial<Plate>) => void; onOpen: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    const o = new IntersectionObserver((e) => { if (e.some((x) => x.isIntersecting)) { setSeen(true); o.disconnect(); } }, { rootMargin: '300px' });
    if (ref.current) o.observe(ref.current);
    return () => o.disconnect();
  }, []);
  const src = usePlatePicture(i, seen);
  const menu = useContextMenu();
  const todo = left(i);
  const parts = (i.objects || []).map((o) => (o.count > 1 ? `${o.count}× ${o.name}` : o.name)).join(', ');
  const ready = todo && !running && !i.skipped ? loadedOn(i.filaments, printers) : [];
  const openMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    menu(e, [
      { label: `Print one more (${i.want + 1} in total)`, onClick: () => onChange({ want: i.want + 1 }) },
      ...(i.want > 1 ? [{ label: `Print one fewer (${i.want - 1} in total)`, onClick: () => onChange({ want: i.want - 1 }) }] : []),
      ...(i.done > 0 ? [{ label: 'Take back the last one printed', onClick: () => onChange({ done: i.done - 1 }) }] : []),
      { label: '', sep: true },
      { label: i.skipped ? 'Put back on the list' : 'Leave this one out', onClick: () => onChange({ skipped: !i.skipped }) },
      { label: 'Show the file', onClick: onOpen },
    ]);
  };
  return (
    <div ref={ref} className={cx('plate', !todo && 'done', i.skipped && 'out', running && 'live')} onContextMenu={openMenu}>
      <button className="plate-pic" onClick={onOpen} title="Show the file">
        {src ? <img src={src} alt="" /> : <LuBox className={cx(src === undefined && 'wait')} />}
        {i.want > 1 && <span className="plate-n" title={`${i.done} of ${i.want} printed`}>{Math.min(i.done, i.want)} of {i.want}</span>}
      </button>
      <div className="plate-b">
        <div className="plate-t"><b title={i.title}>{i.title}</b><button className="btn ghost sm icon" title="More" aria-label={`More for ${i.title}`} onClick={openMenu}><LuEllipsis /></button></div>
        {many && <div className="small dim ell" title={i.file.path}>{i.file.name}</div>}
        {parts && parts !== i.title && <div className="small muted plate-parts" title={parts}>{parts}</div>}
        <div className="plate-f">
          <span className="swatches">{(i.filaments || []).map((f, k) => <Swatch key={k} f={f} />)}</span>
          <span className="small dim">{i.seconds ? `${hm(i.seconds)}${i.grams ? ` · ${grams(i.grams)}` : ''}` : i.index ? 'Not sliced yet' : ''}</span>
        </div>
        {ready.length > 0 && <div className="small dim ell" title="Every filament this plate uses looks loaded there, going by type and color">Filament loaded on {ready.map((p) => p.name).join(' and ')}</div>}
        {running ? <div className="plate-live small">
          <div className="pp-bar big"><i style={{ width: `${running.progress || 0}%` }} /></div>
          <span>{running.stage === 'pause' ? 'Paused' : 'Printing'} on {running.name}</span><span className="dim">{running.progress ?? 0}%{running.remainingMin ? ` · ${fmtMin(running.remainingMin)} left` : ''}</span>
        </div> : i.skipped ? <button className="btn sm" onClick={() => onChange({ skipped: false })}>Put back</button>
          : todo ? <button className="btn sm" onClick={() => onChange({ done: i.done + 1 })}><LuCheck /> Mark printed</button>
          : <div className="small plate-ok"><LuCircleCheck /> Printed{i.lastAt ? ` ${ago(i.lastAt)}` : ''}</div>}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- the tab

type Sort = 'file' | 'filament' | 'short' | 'long';
const SORTS: [Sort, string][] = [['file', 'Plate order'], ['filament', 'Filament (fewest swaps)'], ['short', 'Shortest first'], ['long', 'Longest first']];

function itemsOf(d: PrintList | undefined): Item[] {
  return (d?.files || []).flatMap((file) => file.plates.map((p) => ({
    ...p, file, key: `${file.fileId}#${p.index}`,
    title: p.name || (p.index === 0 || file.plates.length === 1 ? file.name : `Plate ${p.index}`),
  })));
}

/** Total time, weight and count of what's left. */
function toGo(items: Item[]) {
  const live = items.filter((i) => !i.skipped);
  const open = live.filter((i) => left(i) > 0);
  return {
    want: live.reduce((n, i) => n + i.want, 0), done: live.reduce((n, i) => n + Math.min(i.done, i.want), 0),
    seconds: open.reduce((n, i) => n + left(i) * (i.seconds || 0), 0), grams: open.reduce((n, i) => n + left(i) * (i.grams || 0), 0),
    unsliced: open.filter((i) => i.index > 0 && !i.seconds).length, open,
  };
}

/** Filament still needed, by type and colour, most first. */
function filamentToGo(open: Item[]): Filament[] {
  const by = new Map<string, Filament>();
  for (const i of open) for (const f of i.filaments || []) {
    if (!f.grams) continue;
    const k = `${f.type}|${(f.color || '').slice(0, 7).toUpperCase()}`;
    const e = by.get(k) || { type: f.type, color: f.color, grams: 0 };
    e.grams = (e.grams || 0) + f.grams * left(i);
    by.set(k, e);
  }
  return [...by.values()].sort((a, b) => (b.grams || 0) - (a.grams || 0));
}

function FilamentNeed({ f, printers }: { f: Filament; printers: PrinterStatus[] | null }) {
  const spools = online(printers).flatMap((p) => p.spools!.filter((s) => sameFilament(f, s)).map((s) => ({ p, s })));
  const has = spools.map(({ s }) => (s.remain != null && s.weight ? (s.remain / 100) * s.weight : null));
  const short = spools.length > 0 && has.every((g) => g != null && g < (f.grams || 0));
  const tip = spools.length ? spools.map(({ p, s }, k) => `${p.name}, ${s.slot || 'spool'}${has[k] != null ? `: about ${grams(has[k]!)} left` : ''}`).join('\n') : online(printers).length ? 'Not loaded in a printer Mothball can see' : '';
  return (
    <span className={cx('spool', short && 'active')} title={tip}>
      <i style={{ background: f.color || 'var(--bg4)' }} />{f.type || 'Filament'} <b>{grams(f.grams || 0)}</b>
      {short ? <span>may run out</span> : spools.length ? <span className="dim">loaded</span> : null}
    </span>
  );
}

export function PrintsTab({ ctx }: { ctx: ProjectCtx }) {
  const pid = ctx.project.id;
  const act = useAction();
  const printers = usePrinters();
  // a print ending changes the list, and arrives with the printer's status
  const jobs = (printers || []).map((p) => `${p.stage}:${p.job}`).join('|');
  const list = useLoad(() => call<PrintList>('prints.list', { projectId: pid }), [pid, ctx.scanTick, jobs]);
  const [sort, setSortRaw] = useState<Sort>(() => { try { return (localStorage.getItem('pv.printSort') as Sort) || 'file'; } catch { return 'file'; } });
  const setSort = (s: Sort) => { setSortRaw(s); try { localStorage.setItem('pv.printSort', s); } catch { /* ignore */ } };
  const [showDone, setShowDone] = useState(false);
  const [showOut, setShowOut] = useState(false);
  const items = useMemo(() => itemsOf(list.data), [list.data]);
  const live = (printers || []).filter((p) => p.state === 'online' && ACTIVE.has(p.stage || '') && p.plate?.projectId === pid);
  const runs = (i: Item) => live.find((p) => p.plate!.fileId === i.file.fileId && p.plate!.plate === i.index);
  const t = toGo(items);
  const need = filamentToGo(t.open);
  const open = useMemo(() => {
    const color = (i: Item) => (i.filaments || []).map((f) => `${f.type}${f.color}`).sort().join('+');
    const o = [...t.open];
    if (sort === 'filament') o.sort((a, b) => (a.filaments?.length || 9) - (b.filaments?.length || 9) || color(a).localeCompare(color(b)));
    if (sort === 'short' || sort === 'long') o.sort((a, b) => (sort === 'short' ? 1 : -1) * ((a.seconds || (sort === 'short' ? 1e9 : 0)) - (b.seconds || (sort === 'short' ? 1e9 : 0))));
    return o.sort((a, b) => Number(!!runs(b)) - Number(!!runs(a)));
  }, [items, sort, live.map((p) => p.id + p.plate?.plate).join()]);
  const done = items.filter((i) => !i.skipped && left(i) === 0);
  const out = items.filter((i) => i.skipped);
  const many = (list.data?.files.length || 0) > 1 && !list.data?.loose;
  const change = async (i: Item, patch: Partial<Plate>) => { if (await act(() => call('prints.set', { fileId: i.file.fileId, plate: i.index, patch }))) list.reload(); };
  const grid = (a: Item[]) => <div className="plates">{a.map((i) => <PlateCard key={i.key} i={i} many={many} printers={printers} running={runs(i)} onChange={(p) => change(i, p)} onOpen={() => ctx.openFile(i.file.fileId)} />)}</div>;

  if (list.error) return <div className="page"><div className="alert bad">{list.error}</div></div>;
  if (!list.data) return <div className="page muted">Reading the plates…</div>;
  return (
    <div className="page prints">
      {items.length ? <>
        <div className="prints-top">
          <div className="prints-sum">
            <div className="prints-big">{t.done === t.want && t.want > 0 ? 'All printed' : <>{t.done} <span className="dim">of {t.want} printed</span></>}</div>
            <div className="progress"><div style={{ width: `${t.want ? (t.done / t.want) * 100 : 0}%` }} /></div>
            <div className="small muted">
              {[t.seconds > 0 && `${hm(t.seconds)} of printing left`, t.grams > 0 && `${grams(t.grams)} of filament`, t.unsliced > 0 && `${t.unsliced} plate${t.unsliced === 1 ? '' : 's'} not sliced yet, so not counted`].filter(Boolean).join(' · ')
                || (list.data.loose ? 'Save a .3mf project here from Bambu Studio to see plates, times and filament.' : t.open.length ? 'Slice in Bambu Studio and save the project to see times and filament.' : '')}
            </div>
          </div>
          {need.length > 0 && <div className="prints-need"><h3>Filament to go</h3><div className="spools">{need.map((f, k) => <FilamentNeed key={k} f={f} printers={printers} />)}</div></div>}
        </div>
        {open.length > 0 && <>
          <div className="row prints-h"><h2>To print</h2><span className="dim">{open.length}</span><span className="grow" />
            {open.length > 2 && <Dropdown align="right" icon={<LuArrowUpDown />} label={`Sort by: ${SORTS.find((x) => x[0] === sort)![1].replace(/ \(.*/, '')}`} sections={[{ items: SORTS.map(([k, label]) => ({ key: k, label, checked: sort === k, onSelect: () => setSort(k) })) }]} />}
          </div>
          {grid(open)}
        </>}
        <Fold title="Printed" n={done.length} open={showDone || (!open.length && done.length > 0)} onToggle={() => setShowDone((x) => !x)}>{grid(done)}</Fold>
        <Fold title="Left out" n={out.length} open={showOut} onToggle={() => setShowOut((x) => !x)}>{grid(out)}</Fold>
      </> : <Empty icon={<LuPrinter />} title="Nothing to print yet">
        <p className="muted" style={{ margin: 0, maxWidth: 440 }}>Save your Bambu Studio project (.3mf) in this project's folder and every plate shows up here with its picture, time and filament. STL and other model files work too.</p>
        <button className="btn" onClick={() => ctx.openFiles()}>Open Files</button>
      </Empty>}
      <PrintHistory log={list.data.log} projectId={pid} onChanged={() => { list.reload(); ctx.reload(); }} />
    </div>
  );
}

function Fold({ title, n, open, onToggle, children }: { title: string; n: number; open: boolean; onToggle: () => void; children: React.ReactNode }) {
  if (!n) return null;
  return <section><button className="prints-fold" aria-expanded={open} onClick={onToggle}>{open ? <LuChevronDown /> : <LuChevronRight />}{title} <span className="dim">{n}</span></button>{open && children}</section>;
}

// ---------------------------------------------------------------- history

/** Today as YYYY-MM-DD in local time (toISOString would give the UTC date). */
const localToday = () => { const d = new Date(); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; };
/** A print log entry's date, in the same local format for printer and hand-logged entries. */
const logDate = (e: { at?: number; date?: string }) => {
  if (e.at) return new Date(e.at).toLocaleDateString();
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(e.date || '');
  return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).toLocaleDateString() : e.date || '';
};
/** Grams shown beside an entry only when no filament chip already says it. */
const looseGrams = (e: { grams?: string; filaments?: { grams?: number }[] }) => (e.grams && !(e.filaments || []).some((f) => f.grams) ? e.grams : '');

function PrintHistory({ log, projectId, onChanged }: { log: LogEntry[]; projectId: string; onChanged: () => void }) {
  const [all, setAll] = useState(false);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<number | null>(null);
  const [text, setText] = useState('');
  const blank = () => ({ date: localToday(), result: 'success', notes: '', grams: '', time: '' });
  const [draft, setDraft] = useState(blank);
  const act = useAction();
  const rows = log.map((e, index) => ({ e, index })).reverse();
  const ok = log.filter((e) => e.result === 'success').length;
  const send = async (a: Record<string, unknown>) => { if (await act(() => call('prints.log', { projectId, ...a }))) { setEditing(null); onChanged(); return true; } return false; };
  return (
    <section className="prints-log">
      <div className="row prints-h"><h2>History</h2>{log.length > 0 && <span className="dim">{ok} printed{log.length > ok ? `, ${log.length - ok} failed or stopped` : ''}</span>}<span className="grow" />
        <button className="btn sm ghost" onClick={() => setAdding((x) => !x)}><LuPlus /> Log a print</button></div>
      {adding && <form className="row log-add" onSubmit={async (e) => { e.preventDefault(); if (await send({ entry: draft })) { setAdding(false); setDraft(blank()); } }}>
        <input className="input" type="date" aria-label="Date" style={{ width: 140 }} value={draft.date} onChange={(e) => setDraft({ ...draft, date: e.target.value })} />
        <select className="input" aria-label="Result" style={{ width: 110 }} value={draft.result} onChange={(e) => setDraft({ ...draft, result: e.target.value })}><option value="success">Printed</option><option value="failure">Failed</option></select>
        <input className="input" autoFocus placeholder="What it was, settings, what went wrong" value={draft.notes} onChange={(e) => setDraft({ ...draft, notes: e.target.value })} />
        <input className="input" aria-label="Grams" style={{ width: 70 }} placeholder="g" value={draft.grams} onChange={(e) => setDraft({ ...draft, grams: e.target.value })} />
        <input className="input" aria-label="Time" style={{ width: 80 }} placeholder="time" value={draft.time} onChange={(e) => setDraft({ ...draft, time: e.target.value })} />
        <button className="btn primary" disabled={!draft.notes.trim()}>Add</button>
      </form>}
      {!log.length && !adding && <div className="small muted">Prints from a printer connected in Settings are added here when they finish, fail or are stopped, and checked off above.</div>}
      {(all ? rows : rows.slice(0, 8)).map(({ e, index }) => (
        <div key={index} className="log-row small">
          {e.result === 'success' ? <LuCircleCheck /> : <LuCircleX className="bad-text" />}
          <span className="dim" title={e.source === 'printer' ? 'Logged automatically from the printer' : undefined}>{logDate(e)}</span>
          {editing === index
            ? <form className="grow" onSubmit={(ev) => { ev.preventDefault(); send({ index, was: e.notes || '', notes: text }); }}><input className="input sm" autoFocus value={text} aria-label="Note" onChange={(ev) => setText(ev.target.value)} onBlur={() => setEditing(null)} onKeyDown={(ev) => ev.key === 'Escape' && setEditing(null)} /></form>
            : <button className="linklike grow log-note" title="Edit this note" onClick={() => { setText(e.notes || ''); setEditing(index); }}>{e.notes || 'Add a note'}</button>}
          {(e.filaments || []).map((f, j) => <SpoolChip key={j} s={f} />)}
          <span className="dim">{[looseGrams(e) && `${looseGrams(e)} g`, e.time].filter(Boolean).join(' · ')}</span>
          <button className="btn ghost sm icon" title="Remove from the history" aria-label="Remove" onClick={() => send({ index, was: e.notes || '', remove: true })}><LuTrash2 /></button>
        </div>
      ))}
      {rows.length > 8 && <button className="linklike small" onClick={() => setAll((x) => !x)}>{all ? 'Show fewer' : `Show all ${rows.length}`}</button>}
    </section>
  );
}

// ---------------------------------------------------------------- overview card

/** "12 of 30 printed" on the project's Overview. */
export function PrintsCard({ projectId, tick, onOpen }: { projectId: string; tick: number; onOpen: () => void }) {
  const list = useLoad(() => call<PrintList>('prints.list', { projectId }), [projectId, tick]);
  const t = toGo(itemsOf(list.data));
  return (
    <button className="ov2-card" onClick={onOpen} title="Open the Prints tab">
      <span className="k"><LuPrinter /> Prints</span>
      <span className="v">{t.want ? (t.done === t.want ? 'All printed' : `${t.done} of ${t.want}`) : '-'}</span>
      <span className="s">{t.want ? (t.seconds ? `${hm(t.seconds)} left${t.grams ? ` · ${grams(t.grams)}` : ''}` : t.open[0] ? `Next: ${t.open[0].title}` : `${list.data!.log.length} in the history`) : 'Add a .3mf to see its plates'}</span>
    </button>
  );
}
