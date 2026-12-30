import { useEffect, useMemo, useState, type ReactNode } from 'react';
import {
  LuTriangleAlert, LuGitCompareArrows, LuCircleCheck, LuCircleX, LuFileWarning, LuPencil,
  LuNotebookPen, LuListTodo, LuHistory, LuChevronRight, LuDiff, LuBug, LuImage, LuCode,
  LuFileClock, LuSlidersHorizontal, LuClock, LuFolderX, LuFiles, LuPlug, LuMessageSquarePlus } from 'react-icons/lu';
import { DepsBody, depsSummary, type Dep } from './Deps';
import { PrintsCard } from './Prints';
import { call } from '../ipc';
import { KindIcon, StatusPill, useAction, useLoad, useConfirm, useToast } from '../components/common';
import { PictureDialog, useThumb } from './ProjectPicture';
import { ago, bytes, cx, dateTime } from '../format';
import { CompareDialog, RevealButton } from './Versions';
import { TimeCard, fmtHM } from './TimeCard';
import { PanelBoard } from '../components/Panels';
import { WhyNote } from '../components/WhyNote';
import type { ProjectCtx } from './Project';
import { typeKeyOf, typeLabel, useTypes } from '../types';
import { moduleFor } from './typeFields';
import { EditProjectDialog, tocText } from './EditProject';

const PRINT_STATUS_DOT: Record<string, string> = { REPRINT_READY: 'on', TEST_FIT_PASSED: 'on', SLICED_UNTESTED: 'half', NEEDS_WORK: 'half' };

export function Overview({ ctx }: { ctx: ProjectCtx }) {
  const p = ctx.project;
  const act = useAction();
  const confirm = useConfirm();
  const toast = useToast();
  const [editing, setEditing] = useState<null | 'general' | 'details' | 'files'>(null);
  const [compare, setCompare] = useState<{ fileId: string; name: string } | null>(null);
  const reviews = useLoad(() => call<any[]>('files.reviews', { projectId: p.id }), [p.id, ctx.scanTick]);
  // newest first: what you just did is on top
  const changed = useLoad(() => call<any[]>('files.list', { projectId: p.id, changedOnly: true, sort: 'changed', limit: 50 }), [p.id, ctx.scanTick]);
  const missing = useLoad(() => call<any[]>('files.list', { projectId: p.id, state: 'missing', limit: 5000 }), [p.id, ctx.scanTick]);
  // folders this mod type's game writes on its own (demos, logs…), for projects not ignoring them yet
  const ignoreSug = useLoad(() => call<{ subtype: string; folders: { rule: string; folder: string; files: number; missing: number }[] }>('projects.ignoreSuggestions', { id: p.id }), [p.id, ctx.scanTick]);
  const sugFolders = ignoreSug.data?.folders || [];
  const [openGroup, setOpenGroup] = useState<string | null>(null);
  const [whyFor, setWhyFor] = useState<string | null>(null); // "Why?" box open for this changed file
  const [whyText, setWhyText] = useState('');
  // missing files grouped by folder: 3+ in one folder collapse into one row
  const missingGroups = useMemo(() => {
    const by = new Map<string, any[]>();
    for (const f of missing.data || []) {
      const d = f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : '';
      if (!by.has(d)) by.set(d, []);
      by.get(d)!.push(f);
    }
    return [...by.entries()].map(([dir, files]) => ({ dir, files })).sort((a, b) => b.files.length - a.files.length || a.dir.localeCompare(b.dir));
  }, [missing.data]);
  const groups = useLoad(() => call<any[]>('files.groups', { projectId: p.id }), [p.id, ctx.scanTick]);
  const tasks = useLoad(() => call<any[]>('tasks.list', { projectId: p.id }), [p.id]);
  const notes = useLoad(() => call<any[]>('notes.tree', { projectId: p.id }), [p.id]);
  const timeline = useLoad(() => call<any[]>('timeline.list', { projectId: p.id, limit: 8 }), [p.id, ctx.scanTick]);
  const recent = useLoad(() => call<any[]>('files.list', { projectId: p.id, sort: 'changed', limit: 6 }), [p.id, ctx.scanTick]);
  // same picture as the dashboard card (dark or tiny automatic picks are skipped)
  const thumb = useThumb(p);
  const [picking, setPicking] = useState(false);

  useTypes();
  const tkey = typeKeyOf(p.category, p.module);
  const mod = moduleFor(tkey);
  const filled = mod ? mod.fields.filter((f) => (p.module?.[f.key] || '').toString().trim()) : [];
  const custom = Object.entries((p.module?.custom || {}) as Record<string, string>).filter(([, v]) => v);
  const nextTasks = (tasks.data || []).filter((t) => t.status !== 'done').slice(0, 5);
  const attention = (reviews.data?.length || 0) + (changed.data?.length || 0) + (missing.data?.length || 0) + (sugFolders.length ? 1 : 0);
  const ignoreFolders = async (dirs: { dir: string; anywhere: boolean }[], title: string, body: ReactNode) => {
    if (!(await confirm({ title, confirm: 'Stop tracking', body }))) return;
    let kept = 0, done = false;
    await act(async () => {
      for (const d of dirs) kept += (await call<{ kept: number }>('files.ignoreFolder', { projectId: p.id, dir: d.dir, anywhere: d.anywhere })).kept;
      done = true;
    });
    if (done) toast(kept ? `No longer tracked. ${kept} file${kept === 1 ? '' : 's'} with your notes or backups ${kept === 1 ? 'was' : 'were'} kept; forget ${kept === 1 ? 'it' : 'them'} yourself if not needed.` : 'No longer tracked', 'success');
    missing.reload(); ignoreSug.reload(); ctx.reload();
  };
  const forgetMany = async (files: any[], where: string) => {
    const noted = files.filter((f) => f.hasDocs).length;
    if (await confirm({ title: `Forget ${files.length} missing files?`, danger: true, confirm: 'Forget all', body: <>The records for the {files.length} missing files in <span className="mono">{where}</span>{noted ? <>, including notes on {noted} of them,</> : ''} are removed from the vault. Nothing on disk changes. New files there will still be tracked.</> })) {
      await act(() => call('files.forgetMissingMany', { ids: files.map((f) => f.id) })); missing.reload(); ctx.reload();
    }
  };
  const recentNotes = [...(notes.data || [])].sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 5);
  const openCount = (tasks.data || []).filter((t) => t.status !== 'done').length;
  const timeSum = useLoad(() => call<{ totalMs: number }>('time.summary', { projectId: p.id, since: Date.now() }), [p.id, ctx.scanTick]);
  const timeTotal = timeSum.data?.totalMs || 0;
  const [depsTick, setDepsTick] = useState(0);
  const deps = useLoad(() => call<Dep[]>('deps.list', { projectId: p.id }), [p.id, ctx.scanTick, depsTick]);
  const depsRelevant = ['addon', 'game', 'software'].includes(p.category) || !!deps.data?.length;

  const ext = (path: string) => (path.includes('.') ? path.split('.').pop()!.toLowerCase() : '');
  // time in the last 7 days, for the summary card
  const week = useLoad(() => call<{ sessions: { start: number; end: number }[] }>('time.summary', { projectId: p.id, since: Date.now() - 7 * 86_400_000 }), [p.id, ctx.scanTick]);
  const weekMs = (() => { const from = Date.now() - 7 * 86_400_000; return (week.data?.sessions || []).reduce((n, x) => n + Math.max(0, x.end - Math.max(x.start, from)), 0); })();
  // empty details / dependencies don't each take a section: one line offers both
  const [showDeps, setShowDeps] = useState(false);
  // a WoW addon's .toc already says most of what its details would
  const isWow = p.category === 'addon' && (tkey === 'addon:wow' || tkey === 'addon');
  const tocs = useLoad(() => (isWow ? call<any[]>('files.list', { projectId: p.id, exts: ['toc'], limit: 20 }) : Promise.resolve([])), [p.id, isWow, ctx.scanTick]);
  const toc = tocs.data?.length ? [...tocs.data].sort((a, b) => a.path.split('/').length - b.path.split('/').length || a.path.length - b.path.length)[0] : null;
  // the Time panel only once there's time (its controls are on the card until then)
  const [timerTick, setTimerTick] = useState(0);
  useEffect(() => { const on = () => setTimerTick((t) => t + 1); window.addEventListener('pv:timer', on); return () => window.removeEventListener('pv:timer', on); }, []);
  const timer = useLoad(() => call<any>('time.timer'), [timerTick]);
  const timing = timer.data?.projectId === p.id;
  const [showTime, setShowTime] = useState(false);
  const timeShown = !!timeTotal || timing || showTime;
  const detailsEmpty = !filled.length && !custom.length;
  const depsEmpty = depsRelevant && !deps.data?.length && !showDeps;
  // "Print details" → "print details", but "WoW addon details" / "IW4X mod details" keep their capitals
  const lowerFirst = (t: string) => (/^[A-Z][a-z]*(\s|$)/.test(t) ? t[0].toLowerCase() + t.slice(1) : t);
  const detailsAsk = mod && detailsEmpty && !toc;
  const emptyParts = [detailsAsk && lowerFirst(mod!.title || 'Details'), depsEmpty && 'dependencies'].filter(Boolean) as string[];
  const emptyLine = emptyParts.length ? (
    <div className="ov2-empty small">
      <span>No {emptyParts.join(' or ')} yet.</span>
      {detailsAsk && <a href="#" onClick={(e) => { e.preventDefault(); setEditing('details'); }}>Add {p.category === '3d-printing' ? 'print details' : 'details'}</a>}
      {depsEmpty && <a href="#" onClick={(e) => { e.preventDefault(); setShowDeps(true); }} title="Files this project needs that live outside it, like a modded DLL">Add a dependency</a>}
    </div>
  ) : null;
  return (
    <div className="page ov2">
      <PanelBoard storageKey="overview" defaults={{ main: ['attention', 'recent', 'inside', 'details', 'deps'], rail: ['time', 'next', 'activity', 'notes'] }}
        zoneClass={{ main: 'ov2-main', rail: 'ov2-rail' }}
        before={{ main: <>
          <div className="ov2-hero">
          {thumb && <button className="ov2-pic" title="Change the picture" onClick={() => setPicking(true)}><img src={thumb.src} alt="" style={{ objectFit: thumb.fit || 'cover', objectPosition: `${thumb.x ?? 50}% ${thumb.y ?? 50}%` }} /></button>}
          <div className="ov2-about">
            {p.description
              ? <p className="ov-desc">{p.description}</p>
              : <p className="muted" style={{ margin: 0 }}><a href="#" onClick={(e) => { e.preventDefault(); setEditing('general'); }}>Add a description</a> of what this project is.</p>}
            <div className="ov2-facts">
              <span>{typeLabel(tkey)}</span>
              {p.status !== 'Active' && <StatusPill status={p.status} />}
              {p.group && <span>in {p.group}</span>}
              <span title={p.mode === 'linked' ? 'Mothball tracks the files where they are' : 'Mothball keeps the files in its own storage'}>{p.mode === 'linked' ? 'Linked folder' : 'In app storage'}</span>
              <span title={dateTime(p.createdAt)}>added {ago(p.createdAt)}</span>
              {p.tags.map((t) => <span className="tag" key={t}>{t}</span>)}
            </div>
            {p.progress > 0 && <div className="ov2-progress" title={`${p.progress}% done`}><div className="progress"><div style={{ width: `${p.progress}%` }} /></div><span className="small dim">{p.progress}%</span></div>}
            <div className="row" style={{ gap: 6, marginTop: 10 }}>
              <button className="btn sm" onClick={() => setEditing('general')}><LuPencil /> Edit project</button>
              {!thumb && <button className="btn sm ghost" onClick={() => setPicking(true)}><LuImage /> Add a picture</button>}
            </div>
          </div>
        </div>
          <div className="ov2-cards">
            <button className="ov2-card" onClick={() => ctx.openFiles()} title="Open the Files tab">
              <span className="k"><LuFiles /> Files</span><span className="v">{p.fileCount}</span>
              <span className="s">{changed.data?.length ? <><b>{changed.data.length} changed</b> since you looked</> : bytes(p.bytes)}</span>
            </button>
            <button className="ov2-card" onClick={() => ctx.openTimeline()} title="Open the Timeline">
              <span className="k"><LuHistory /> Last change</span><span className="v">{timeline.data?.[0] ? ago(timeline.data[0].at) : '-'}</span>
              <span className="s">{timeline.data?.[0]?.summary.replace(/^File changes detected: /, '') || 'Nothing yet'}</span>
            </button>
            {p.category === '3d-printing' ? <PrintsCard projectId={p.id} tick={ctx.scanTick} onOpen={ctx.openPrints} /> : <div className="ov2-card" title="Time on this project in the last 7 days (timer, logged time and file activity)">
              <span className="k"><LuClock /> Time</span><span className="v">{fmtHM(weekMs) || '0 min'}</span>
              {timeShown ? <span className="s">last 7 days{timeTotal ? ` · ${fmtHM(timeTotal)} in total` : ''}</span>
                : <span className="s ov2-card-acts">
                  <button className="linklike" onClick={async () => { await act(() => call('time.start', { projectId: p.id })); window.dispatchEvent(new CustomEvent('pv:timer')); }}>Start timer</button>
                  <button className="linklike" onClick={() => setShowTime(true)}>Log time</button>
                </span>}
            </div>}
            <button className="ov2-card" onClick={() => ctx.openTask('')} title="Open Tasks & bugs">
              <span className="k"><LuListTodo /> Tasks</span><span className="v">{openCount ? `${openCount} open` : 'None open'}</span>
              <span className="s">{nextTasks[0] ? `Next: ${nextTasks[0].title}` : 'Add one so you know where to pick up'}</span>
            </button>
          </div>
        </> }}
        after={{ main: emptyLine }}
        panels={[
        { id: 'attention', icon: <LuTriangleAlert />, title: 'Needs your attention', summary: `${attention} item${attention === 1 ? '' : 's'} to look at`, meta: attention || undefined, hidden: attention === 0, className: 'ov2-sec attention', body: <>
            {(reviews.data || []).map((r) => (
              <div key={r.id} className="att-row">
                <LuGitCompareArrows />
                <div className="grow small">
                  <div><b>Is this the same file?</b> <span className="mono">{r.missing.path}</span> disappeared and <span className="mono">{r.candidate.path}</span> appeared <span className="dim">({r.reason})</span>.</div>
                  {r.missing.hasDocs && <div className="dim">Confirming moves its notes and history to the new path.</div>}
                </div>
                <button className="btn sm" onClick={async () => { await act(() => call('files.resolveReview', { id: r.id, accept: true }), 'Linked. Notes now follow the file'); reviews.reload(); ctx.reload(); }}><LuCircleCheck /> Same file</button>
                <button className="btn sm" onClick={async () => { await act(() => call('files.resolveReview', { id: r.id, accept: false })); reviews.reload(); ctx.reload(); }}><LuCircleX /> Different</button>
              </div>
            ))}
            {(changed.data || []).map((f) => (
              <div key={f.id}>
                <div className="att-row">
                  <LuFileWarning />
                  <div className="grow small"><span className="mono">{f.path}</span> <span className="dim">changed {ago(f.lastChanged)}</span>{f.hasDocs && <span className="dim">, has notes: check they still apply</span>}</div>
                  {f.versions > 1 && <button className="btn sm" onClick={() => setCompare({ fileId: f.id, name: f.name })}><LuDiff /> What changed?</button>}
                  <button className={cx('btn sm', whyFor === f.id && 'on')} title="Say why it changed: saved on the change, and dismisses it" onClick={() => { setWhyFor(whyFor === f.id ? null : f.id); setWhyText(''); }}><LuMessageSquarePlus /> Why?</button>
                  <button className="btn sm ghost" onClick={() => ctx.openFile(f.id)}>Open</button>
                  <button className="btn sm ghost" onClick={async () => { await act(() => call('files.markReviewed', { ids: [f.id] })); changed.reload(); ctx.reload(); }}>Dismiss</button>
                </div>
                {whyFor === f.id && (
                  <form className="att-why" onSubmit={async (e) => {
                    e.preventDefault();
                    if (!whyText.trim()) return;
                    if (await act(() => call('files.reviewWithNote', { id: f.id, note: whyText }), `Noted why ${f.name} changed`)) { setWhyFor(null); changed.reload(); ctx.reload(); }
                  }}>
                    <input className="input sm" autoFocus value={whyText} maxLength={2000} aria-label={`Why ${f.name} changed`} placeholder="Why did it change? e.g. LLM fix for the back button overlap"
                      onChange={(e) => setWhyText(e.target.value)} onKeyDown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); setWhyFor(null); } }} />
                    <button className="btn sm primary" type="submit" disabled={!whyText.trim()}>Save &amp; dismiss</button>
                  </form>
                )}
              </div>
            ))}
            {sugFolders.length > 0 && (
              <div className="att-row att-suggest">
                <LuFolderX />
                <div className="grow small">
                  <div><b>Stop tracking game output?</b> {typeLabel(tkey)} writes {sugFolders.map((f, i) => <span key={f.rule}>{i ? ', ' : ''}<span className="mono">{f.folder}/</span></span>)} on its own ({sugFolders.reduce((n, f) => n + f.files, 0)} files{sugFolders.some((f) => f.missing) ? `, ${sugFolders.reduce((n, f) => n + f.missing, 0)} already gone` : ''}).</div>
                  <div className="dim">Match demos, logs, crash dumps and screenshots come and go as you play. Your binds and settings in <span className="mono">players/</span> stay tracked.</div>
                </div>
                <button className="btn sm" onClick={() => ignoreFolders(sugFolders.map((f) => ({ dir: f.folder, anywhere: true })), 'Stop tracking game output?',
                  <>Mothball stops tracking every {sugFolders.map((f, i) => <span key={f.rule}>{i ? ', ' : ''}<span className="mono">{f.folder}/</span></span>)} folder in this project. Nothing on disk changes, and files with your notes or backups are kept. To undo it, remove the rule under “Folders and file types to skip” when editing the project.</>)}><LuFolderX /> Stop tracking</button>
                <button className="btn sm ghost" onClick={async () => { await act(() => call('projects.declineIgnoreSuggestions', { id: p.id, rules: sugFolders.map((f) => f.rule) })); ignoreSug.reload(); }}>Keep tracking</button>
              </div>
            )}
            {missingGroups.filter((g) => g.files.length >= 3).map((g) => {
              const where = g.dir ? `${g.dir}/` : 'the project folder';
              const isOpen = openGroup === g.dir;
              return (
                <div key={'g:' + g.dir}>
                  <div className="att-row">
                    <LuTriangleAlert />
                    <div className="grow small"><span className="mono">{where}</span> <span className="dim">{g.files.length} files missing from disk</span></div>
                    <RevealButton open={isOpen} onClick={() => setOpenGroup(isOpen ? null : g.dir)} label={isOpen ? 'Hide files' : 'Show files'} />
                    <button className="btn sm" onClick={() => forgetMany(g.files, where)}>Forget all</button>
                    {g.dir && <button className="btn sm" title="Stop tracking this folder: its files won't show up here again" onClick={() => ignoreFolders([{ dir: g.dir, anywhere: false }], `Stop tracking ${where}?`,
                      <>Mothball stops tracking <span className="mono">{where}</span> and everything in it, including files added there later. Nothing on disk changes, and files with your notes or backups are kept. To undo it, remove the rule under “Folders and file types to skip” when editing the project.</>)}><LuFolderX /> Ignore folder</button>}
                  </div>
                  {isOpen && <div className="att-sub">{g.files.map((f) => (
                    <div key={f.id} className="att-row small">
                      <span className="mono grow">{f.name}</span>
                      <button className="btn sm ghost" onClick={() => ctx.openFile(f.id)}>Open</button>
                    </div>
                  ))}</div>}
                </div>
              );
            })}
            {missingGroups.filter((g) => g.files.length < 3).flatMap((g) => g.files).map((f) => (
              <div key={f.id} className="att-row">
                <LuTriangleAlert />
                <div className="grow small"><span className="mono">{f.path}</span> <span className="dim">is missing from disk</span>{f.hasDocs && <span className="dim">; its notes are kept</span>}</div>
                <button className="btn sm ghost" onClick={() => ctx.openFile(f.id)}>Open</button>
                <button className="btn sm ghost" onClick={async () => {
                  if (await confirm({ title: 'Forget this file?', danger: true, confirm: 'Forget', body: <>The record for <span className="mono">{f.path}</span>{f.hasDocs ? ', including its notes,' : ''} is removed from the vault. Nothing on disk changes.</> })) {
                    await act(() => call('files.forgetMissing', { id: f.id })); missing.reload(); ctx.reload();
                  }
                }}>Forget</button>
              </div>
            ))}
            {(changed.data?.length || 0) > 1 && <button className="btn sm" style={{ marginTop: 6 }} onClick={async () => { await act(() => call('files.markReviewed', { ids: changed.data!.map((f) => f.id) })); changed.reload(); ctx.reload(); }}>Dismiss all changes</button>}
        </> },
        { id: 'recent', icon: <LuFileClock />, summary: recent.data?.[0] ? <>{recent.data[0].name} · {ago(recent.data[0].lastChanged)}</> : undefined, title: 'Recently changed', actions: <button className="btn sm ghost" onClick={() => ctx.openFiles()}>All {p.fileCount} {p.fileCount === 1 ? 'file' : 'files'} <LuChevronRight /></button>, body: <>
          {recent.data?.length ? <div className="ov2-files">
            {recent.data.map((f) => {
              const d = f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/') + 1) : '';
              const canEdit = ['gsc', 'csc', 'gsh', 'lua', 'cfg', 'json', 'txt', 'md', 'cs', 'js', 'ts', 'py', 'ini', 'xml', 'menu', 'toc'].includes(ext(f.path));
              return (
                <div key={f.id} className="ov2-file" onClick={() => ctx.openFile(f.id)}>
                  <KindIcon kind={f.kind} />
                  <span className="mono name">{f.name}</span>
                  <span className="mono dim dir">{d}</span>
                  <span className="dim small when">{ago(f.lastChanged)}</span>
                  {canEdit && <button className="btn ghost sm" title="Edit in Mothball" onClick={(e) => { e.stopPropagation(); ctx.nav.go({ view: 'project', id: p.id, tab: 'files', focus: { type: 'file', id: f.id, action: 'edit', nonce: Date.now() } }); }}><LuCode /></button>}
                </div>
              );
            })}
          </div> : <div className="small muted">{p.fileCount ? 'No files yet.' : p.mode === 'managed' ? 'No files yet. Import some from the Files tab.' : 'No files found in the folder yet. Press Rescan.'}</div>}
        </> },
        { id: 'inside', icon: <LuFiles />, title: "What's inside", summary: insideSummary(groups.data), hidden: !(groups.data || []).some((g) => g.count > 0), body: <Inside groups={groups.data || []} total={p.bytes} onOpen={(id) => ctx.openFiles(id)} /> },
        { id: 'details', icon: <LuSlidersHorizontal />, summary: filled.length || custom.length ? `${filled.length + custom.length} filled in` : toc ? `From ${toc.name}` : 'Nothing filled in yet', title: mod?.title || 'Details', hidden: !mod || (detailsEmpty && !toc), actions: <button className="btn sm ghost" onClick={() => setEditing('details')}><LuPencil /> Edit</button>, body: <>
            {detailsEmpty && toc ? <TocDetails fileId={toc.id} name={toc.path} description={p.description} onOpen={() => ctx.openFile(toc.id)} onOpenFile={(id) => ctx.openFile(id)} />
            : filled.length === 0 && !custom.length ? (
              <p className="muted small" style={{ margin: 0 }}><a href="#" onClick={(e) => { e.preventDefault(); setEditing('details'); }}>Add {p.category === '3d-printing' ? 'material, printer and print time' : 'details'}</a>{p.category === '3d-printing' ? ', or fill them from a .3mf in this project.' : '.'}</p>
            ) : (
              <>
                <dl className="ov2-dl">
                  {filled.filter((f) => !f.multiline).map((f) => (
                    <div key={f.key}><dt>{f.label}</dt>
                      {f.key === 'printStatus'
                        ? <dd><span className="pill"><span className={`dot ${PRINT_STATUS_DOT[p.module[f.key]] || 'off'}`} style={p.module[f.key] === 'FAILED_PRINT' ? { background: 'var(--bad)' } : undefined} />{p.module[f.key].replace(/_/g, ' ').toLowerCase()}</span></dd>
                        : <dd>{p.module[f.key]}</dd>}
                    </div>
                  ))}
                  {custom.map(([k, v]) => <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}
                </dl>
                {filled.filter((f) => f.multiline).map((f) => (
                  <div key={f.key} style={{ marginTop: 12 }}><h3>{f.label}</h3><div className="small" style={{ whiteSpace: 'pre-wrap', marginTop: 4 }}>{p.module[f.key]}</div></div>
                ))}
              </>
            )}
        </> },
        { id: 'deps', icon: <LuPlug />, title: 'Dependencies', summary: depsSummary(deps.data), hidden: !depsRelevant || (!deps.data?.length && !showDeps), body: <DepsBody projectId={p.id} deps={deps.data} onChanged={() => setDepsTick((t) => t + 1)} /> },
        { id: 'time', icon: <LuClock />, summary: timeTotal ? `${fmtHM(timeTotal)} in total` : 'No time recorded yet', title: 'Time', hidden: !timeShown, body: <>
          <TimeCard projectId={p.id} onTimerChange={() => window.dispatchEvent(new CustomEvent('pv:timer'))} />
        </> },
        { id: 'next', icon: <LuListTodo />, summary: openCount ? `${openCount} open${nextTasks[0] ? ` · ${nextTasks[0].title}` : ''}` : 'Nothing open', title: 'Next up', hidden: !openCount, actions: <button className="btn sm ghost" onClick={() => ctx.openTask('')}>Board <LuChevronRight /></button>, body: <>
          {nextTasks.length ? nextTasks.map((t) => (
            <div key={t.id} className="linkrow" onClick={() => ctx.openTask(t.id)}>
              {t.kind === 'bug' ? <LuBug color="var(--accent)" /> : <span className={`prio p${t.priority}`} title={['Low', 'Normal', 'High', 'Urgent'][t.priority] + ' priority'} />}
              <span className="grow">{t.title}</span><span className="dim small">{t.status.replace('_', ' ')}</span>
            </div>
          )) : <div className="muted small"><a href="#" onClick={(e) => { e.preventDefault(); ctx.openTask(''); }}>Add a task</a> so you know where to pick up next time.</div>}
        </> },
        { id: 'notes', icon: <LuNotebookPen />, summary: (notes.data?.length || 0) ? `${notes.data!.length} note${notes.data!.length === 1 ? '' : 's'}${recentNotes[0] ? ` · ${recentNotes[0].title}` : ''}` : 'No notes yet', title: 'Notes', actions: <button className="btn sm ghost" onClick={() => ctx.openNote('')}>All <LuChevronRight /></button>, body: <>
          {recentNotes.length ? recentNotes.map((n) => (
            <div key={n.id} className="linkrow" onClick={() => ctx.openNote(n.id)}><span className="grow">{n.title}</span><span className="dim small">{ago(n.updatedAt)}</span></div>
          )) : <div className="muted small"><a href="#" onClick={(e) => { e.preventDefault(); ctx.openNote(''); }}>Write the first note</a>: setup steps, decisions, how things fit together.</div>}
        </> },
        { id: 'activity', icon: <LuHistory />, summary: timeline.data?.[0] ? <>{timeline.data[0].summary} · {ago(timeline.data[0].at)}</> : undefined, title: 'Activity', actions: <button className="btn sm ghost" onClick={() => ctx.openTimeline()}>Timeline <LuChevronRight /></button>, body: <>
          {(timeline.data || []).slice(0, 3).map((e) => (
            <div key={e.id} className="why-host small" style={{ padding: '3px 0' }} title={e.note ? `Why: ${e.note}` : undefined}>
              <WhyNote note={e.note} onSave={async (n) => { await call('timeline.setNote', { id: e.id, note: n }); timeline.reload(); }}>
                {(add) => <div className="row" style={{ alignItems: 'baseline', gap: 6 }}><span className="grow" style={e.manual ? { fontWeight: 600 } : undefined}>{e.summary}</span>{add}<span className="dim" style={{ whiteSpace: 'nowrap' }}>{ago(e.at)}</span></div>}
              </WhyNote>
            </div>
          ))}
        </> },
      ]} />

      {picking && <PictureDialog p={p} onClose={() => setPicking(false)} onSaved={() => { setPicking(false); ctx.reload(); ctx.nav.refreshProjects(); }} />}
      {editing && <EditProjectDialog ctx={ctx} initialTab={editing} onClose={() => setEditing(null)} />}
      {compare && <CompareDialog fileId={compare.fileId} title={compare.name} onClose={() => setCompare(null)} onRestored={() => { ctx.scan(true); }} />}
    </div>
  );
}

// ---------------------------------------------------------------- edit dialog

function insideRows(groups: any[]) {
  const seen = new Set<string>();
  return groups.map((g) => {
    let count = 0, size = 0;
    for (const f of g.found || []) {
      if (seen.has(f.ext)) continue;
      seen.add(f.ext);
      count += f.count; size += f.bytes || 0;
    }
    return { ...g, count, size };
  }).filter((g) => g.count > 0);
}

function insideSummary(groups?: any[]) {
  const rows = insideRows(groups || []).sort((a, b) => b.count - a.count);
  return rows.slice(0, 3).map((g) => `${g.label} ${g.count}`).join(' · ') || undefined;
}

/** A bar of the project's files by kind (shades of the accent), with a legend that opens the Files tab filtered. */
function Inside({ groups, total, onOpen }: { groups: any[]; total: number; onOpen: (id: string) => void }) {
  const rows = insideRows(groups).sort((a, b) => (a.id === 'other' ? 1 : b.id === 'other' ? -1 : b.count - a.count));
  const n = rows.reduce((x, g) => x + g.count, 0);
  if (!n) return null;
  const shade = (i: number) => `color-mix(in srgb, var(--accent) ${Math.max(22, 100 - i * 18)}%, var(--bg2))`;
  return (
    <div>
      <div className="ov2-bar" role="img" aria-label={rows.map((g) => `${g.label} ${g.count}`).join(', ')}>
        {rows.map((g, i) => <span key={g.id} style={{ flexGrow: g.count, background: shade(i) }} title={`${g.label}: ${g.count} files`} />)}
      </div>
      <div className="ov2-legend">
        {rows.map((g, i) => (
          <button key={g.id} className="ov2-leg" onClick={() => onOpen(g.id)} title={`${g.hint ? g.hint + '. ' : ''}${(g.found || []).map((f: any) => `${f.ext ? '.' + f.ext : 'no extension'} ${f.count}`).join(', ')}`}>
            <span className="sw" style={{ background: shade(i) }} /><span className="l">{g.label}</span><span className="n">{g.count}</span><span className="b">{bytes(g.size)}</span>
          </button>
        ))}
        <span className="ov2-leg total"><span className="l">Total</span><span className="n">{n}</span><span className="b">{bytes(total)}</span></span>
      </div>
    </div>
  );
}

/** A WoW addon's details as its .toc states them, plus a check of its load order. */
function TocDetails({ fileId, name, description, onOpen, onOpenFile }: { fileId: string; name: string; description?: string; onOpen: () => void; onOpenFile: (id: string) => void }) {
  const d = useLoad(() => call<any>('symbols.toc', { fileId }), [fileId]);
  if (d.error) return <div className="small muted">Couldn't read {name}: {d.error}</div>;
  if (!d.data) return <div className="small muted">Reading {name}…</div>;
  const fl = d.data.fields || {};
  const versions: string[] = d.data.gameVersions || [];
  const game = versions.map((v) => `${Number(v.split('.')[0]) >= 11 ? 'Retail' : 'Classic'} ${v}`).join(', ');
  const rows: [string, string][] = [
    ['Game', game],
    ['Version', tocText(fl.Version)],
    ['Author', tocText(fl.Author)],
    // the .toc's Notes are often the project description already
    ['Description', tocText(fl.Notes).toLowerCase() === (description || '').trim().toLowerCase() ? '' : tocText(fl.Notes)],
    ['Saved variables', [fl.SavedVariables, fl.SavedVariablesPerCharacter && `${fl.SavedVariablesPerCharacter} (per character)`].filter(Boolean).join(', ')],
    ['Needs', tocText(fl.RequiredDeps || fl.Dependencies)],
    ['Optional', tocText(fl.OptionalDeps)],
  ].filter(([, v]) => v) as [string, string][];
  const files: any[] = d.data.files || [];
  const missing = files.filter((f) => f.status === 'missing');
  const notLoaded: any[] = d.data.notLoaded || [];
  const ok = files.filter((f) => f.status === 'ok').length;
  return (
    <>
      <dl className="ov2-dl">{rows.map(([k, v]) => <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}</dl>
      <div className="ov2-toccheck small">
        {!missing.length && !notLoaded.length
          ? <div><LuCircleCheck color="var(--ok)" /> Loads {ok} file{ok === 1 ? '' : 's'}; every Lua and XML file in the addon is in the load order.</div>
          : <>
            {missing.length > 0 && <div><LuTriangleAlert color="var(--warn)" /> The .toc lists {missing.length} file{missing.length === 1 ? '' : 's'} that {missing.length === 1 ? "doesn't" : "don't"} exist: <span className="mono">{missing.slice(0, 4).map((f) => f.entry).join(', ')}{missing.length > 4 ? '…' : ''}</span></div>}
            {notLoaded.length > 0 && <div><LuTriangleAlert color="var(--warn)" /> {notLoaded.length} Lua/XML file{notLoaded.length === 1 ? '' : 's'} nothing loads: {notLoaded.slice(0, 4).map((f, i) => <span key={f.fileId}>{i ? ', ' : ''}<button className="linklike mono" onClick={() => onOpenFile(f.fileId)}>{f.path.split('/').pop()}</button></span>)}{notLoaded.length > 4 ? '…' : ''}</div>}
          </>}
        <div className="dim">Read from <button className="linklike mono" onClick={onOpen}>{name}</button>. Anything you add with Edit is shown here instead.</div>
      </div>
    </>
  );
}
