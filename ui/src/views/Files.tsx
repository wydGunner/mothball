import { Fragment, useEffect, useMemo, useRef, useState } from 'react';
import type { TextSel } from '../../editor/api';
import { useFileActions, TEXT_EDITABLE, type FileRef } from '../fileActions';
import {
  LuFolder, LuFolderOpen, LuChevronRight, LuChevronDown, LuSearch, 
  LuUpload, LuFilter, LuPencil, LuX, LuFileQuestion, LuCircleCheck, LuImage, LuInfo,
  LuArrowUp, LuArrowDown } from 'react-icons/lu';
import { forgetEditor, markDirty } from '../unsaved';
import { call, isTauri, openPath, pickFiles, type FileDetail, type VFile } from '../ipc';
import { Dropdown, Empty, KindIcon, useAction, useContextMenu, useLoad, useResizable, useToast } from '../components/common';
import { ago, bytes, cx } from '../format';
import { ImportDialog } from './Import';
import type { ProjectCtx } from './Project';
import { EditorPane } from './FileEditor';
import { canEdit, FileDetailPanel } from './FileDetails';

interface DirNode { path: string; name: string; files: number; children: DirNode[] }

function buildTree(dirs: { path: string; files: number }[]): DirNode {
  const root: DirNode = { path: '', name: '(all files)', files: 0, children: [] };
  const map = new Map<string, DirNode>([['', root]]);
  for (const d of [...dirs].sort((a, b) => a.path.localeCompare(b.path))) {
    if (d.path === '') { root.files = d.files; continue; }
    const parent = d.path.includes('/') ? d.path.slice(0, d.path.lastIndexOf('/')) : '';
    const node: DirNode = { path: d.path, name: d.path.split('/').pop()!, files: d.files, children: [] };
    map.set(d.path, node);
    (map.get(parent) || root).children.push(node);
  }
  return root;
}

type GroupBy = 'none' | 'folder' | 'type' | 'ext';
const GROUP_BYS: [GroupBy, string][] = [['none', 'No grouping'], ['folder', 'Folder'], ['type', 'File type'], ['ext', 'Extension']];
const KINDS = ['code', 'document', 'config', 'image', 'mesh', 'model', 'gcode', 'archive', 'engine', 'audio', 'video', 'electronics', 'binary', 'font', 'other'];

export function FilesTab({ ctx }: { ctx: ProjectCtx }) {
  const pid = ctx.project.id;
  const [dir, setDir] = useState<string>('');
  const [query, setQuery] = useState('');
  const [kind, setKind] = useState('');
  const [show, setShow] = useState<'all' | 'changed' | 'undocumented' | 'missing' | 'deleted'>('all');
  // sorted by clicking the column headers: 'path' is the default (folder order)
  const [sort, setSort] = useState('path');
  const [reverse, setReverse] = useState(false);
  const sortBy = (k: string) => {
    if (sort !== k) { setSort(k); setReverse(false); }
    else if (!reverse) setReverse(true);
    else { setSort('path'); setReverse(false); }
  };
  const [groupBy, setGroupByRaw] = useState<GroupBy>(() => (localStorage.getItem('pv.fileGroupBy') as GroupBy) || 'none');
  const setGroupBy = (g: GroupBy) => { setGroupByRaw(g); localStorage.setItem('pv.fileGroupBy', g); setClosedSecs([]); };
  const [closedSecs, setClosedSecs] = useState<string[]>([]);
  // Always opens on every file; the type chips narrow it down on request.
  const [group, setGroup] = useState<string>(ctx.fileGroup || 'all');
  const groups = useLoad(() => call<{ id: string; label: string; hint: string; count: number; exts: string[]; found: { ext: string; count: number }[] }[]>('files.groups', { projectId: pid }), [pid, ctx.scanTick]);
  useEffect(() => { if (ctx.fileGroup) setGroup(ctx.fileGroup); }, [ctx.fileGroup]);
  const exts = useMemo(() => {
    const gs = groups.data || [];
    const g = gs.find((x) => x.id === group);
    return g ? g.exts : null;
  }, [group, groups.data]);
  const [selected, setSelectedRaw] = useState<string | null>(ctx.focus?.type === 'file' ? ctx.focus.id : null);
  // Editor tabs: every open editor stays mounted (hidden when not active), so
  // switching files never loses unsaved changes. `editing` is the active tab,
  // or null when the selected file's notes panel is showing.
  const [tabs, setTabs] = useState<{ id: string; name: string }[]>([]);
  const [editing, setEditingRaw] = useState<string | null>(null);
  const [dirtyTabs, setDirtyTabs] = useState<Set<string>>(new Set());
  const openEditor = (id: string | null, name?: string) => {
    if (id) {
      setTabs((t) => {
        if (t.some((x) => x.id === id)) return t;
        const n = [...t, { id, name: name || files.data?.find((f) => f.id === id)?.name || '…' }];
        // keep at most 8 tabs: drop the oldest one without unsaved changes
        if (n.length > 8) { const i = n.findIndex((x) => x.id !== id && !dirtyTabs.has(x.id)); if (i >= 0) { forgetEditor(n[i].id); n.splice(i, 1); } }
        return n;
      });
      setSelectedRaw(id);
    }
    setEditingRaw(id);
  };
  const closeTab = (id: string) => {
    if (dirtyTabs.has(id) && !window.confirm(`Discard unsaved changes in ${tabs.find((t) => t.id === id)?.name || 'this file'}?`)) return;
    forgetEditor(id);
    setDirtyTabs((d) => { const n = new Set(d); n.delete(id); return n; });
    setTabs((t) => t.filter((x) => x.id !== id));
    if (editing === id) setEditingRaw(null);
  };
  useEffect(() => () => { tabs.forEach((t) => forgetEditor(t.id)); /* eslint-disable-next-line */ }, []);
  useEffect(() => { ctx.keepFilesAlive(tabs.length > 0); /* eslint-disable-next-line */ }, [tabs.length]);
  const [importing, setImporting] = useState<string[] | null>(null);
  const [wide, setWide] = useState(() => localStorage.getItem('pv.editorWide') === '1');
  const toggleWide = () => setWide((w) => { localStorage.setItem('pv.editorWide', w ? '0' : '1'); return !w; });
  const full = wide && !!editing;
  const setSelected = (id: string | null) => {
    if (id === selected && !editing) return;
    setEditingRaw(null);
    setSelectedRaw(id);
  };
  const [multi, setMulti] = useState<Set<string>>(new Set());
  const [expanded, setExpanded] = useState<Set<string>>(new Set(['']));
  const tree = useResizable('filetree', 240, 160, 500);
  const listW = useResizable('filelist', 460, 280, 900);
  const act = useAction();
  const toast = useToast();
  const menu = useContextMenu();
  const fileActions = useFileActions();

  // Reveal/open requests (from search, links, Overview). Clears filters that could
  // hide the file, opens its folder, selects it, and scrolls it into view.
  const pendingReveal = useRef<string | null>(null);
  const [highlightV, setHighlightV] = useState<string | undefined>(undefined);
  const [gotoLine, setGotoLine] = useState<{ line: number; nonce: number; fileId: string; sel?: TextSel } | undefined>(undefined);
  useEffect(() => {
    const fc = ctx.focus;
    if (fc?.type === 'folder') {
      setQuery(''); setKind(''); setGroup('all'); setShow('all'); setDir(fc.id); setSelectedRaw(null); setEditingRaw(null); setHighlightV(undefined);
      return;
    }
    if (fc?.type !== 'file' || !fc.id) return;
    call<FileDetail>('files.get', { id: fc.id }).then((f) => {
      const parent = f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : '';
      setQuery(''); setKind(''); setGroup('all');
      setShow(f.state === 'deleted' ? 'deleted' : f.state === 'missing' ? 'missing' : 'all');
      setDir(fc.action === 'reveal' ? parent : '');
      setSelectedRaw(f.id);
      if (fc.action === 'edit' && f.state === 'present') openEditor(f.id, f.name); else setEditingRaw(null);
      if (fc.action === 'edit' && fc.line) setGotoLine({ line: fc.line, nonce: Date.now(), fileId: f.id, sel: fc.sel });
      setHighlightV(fc.action === 'history' ? fc.versionId || '' : undefined);
      pendingReveal.current = f.id;
    }).catch(() => setSelectedRaw(fc.id));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ctx.focus]);

  const dirs = useLoad(() => call<{ path: string; files: number }[]>('files.dirs', { projectId: pid }), [pid, ctx.scanTick]);
  const files = useLoad(() => call<VFile[]>('files.list', {
    projectId: pid, query, kind: kind || null, dir: dir || null, sort, reverse, exts,
    state: show === 'missing' ? 'missing' : show === 'deleted' ? 'deleted' : null, changedOnly: show === 'changed', undocumented: show === 'undocumented', limit: 5000,
  }), [pid, query, kind, dir, show, sort, reverse, ctx.scanTick, group, exts?.join(',')]);
  const root = useMemo(() => buildTree(dirs.data || []), [dirs.data]);
  useEffect(() => {
    const id = pendingReveal.current;
    if (!id || !files.data?.some((f) => f.id === id)) return;
    pendingReveal.current = null;
    requestAnimationFrame(() => {
      const el = document.querySelector(`[data-fid="${id}"]`) as HTMLElement | null;
      if (!el) return;
      el.scrollIntoView({ block: 'center', behavior: 'smooth' });
      el.classList.remove('flash'); void el.offsetWidth; el.classList.add('flash');
    });
  }, [files.data]);

  // reveal the selected file's folder in the tree
  useEffect(() => {
    const f = files.data?.find((x) => x.id === selected);
    if (!f) return;
    const parts = f.path.split('/').slice(0, -1);
    setExpanded((e) => { const n = new Set(e); parts.forEach((_, i) => n.add(parts.slice(0, i + 1).join('/'))); return n; });
  }, [selected, files.data]);

  // Optional grouping of the list (folder / type / extension), with collapsible headers.
  const fileSections = useMemo(() => {
    const all = files.data || [];
    if (groupBy === 'none') return [{ key: '', label: '', items: all }];
    const m = new Map<string, VFile[]>();
    const keyOf = (f: VFile) => {
      if (groupBy === 'folder') { const rel = dir ? f.path.slice(dir.length + 1) : f.path; return rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : ''; }
      if (groupBy === 'ext') return f.ext ? '.' + f.ext : '';
      return (groups.data || []).find((g) => g.id !== 'other' && g.exts.includes(f.ext))?.label || '';
    };
    for (const f of all) { const k = keyOf(f); m.set(k, [...(m.get(k) || []), f]); }
    let keys = [...m.keys()];
    if (groupBy === 'folder') keys.sort((a, b) => (a === '' ? -1 : b === '' ? 1 : a.localeCompare(b, undefined, { sensitivity: 'base' })));
    else if (groupBy === 'ext') keys.sort((a, b) => (a === '' ? 1 : b === '' ? -1 : m.get(b)!.length - m.get(a)!.length || a.localeCompare(b)));
    else { const order = (groups.data || []).map((g) => g.label); keys.sort((a, b) => (a === '' ? 1 : b === '' ? -1 : order.indexOf(a) - order.indexOf(b))); }
    const empty = groupBy === 'folder' ? (dir ? `${dir.split('/').pop()}/ (this folder)` : 'Project root') : groupBy === 'ext' ? '(no extension)' : 'Other files';
    return keys.map((k) => ({ key: k || '\u0000', label: groupBy === 'folder' && k ? k + '/' : k || empty, items: m.get(k)! }));
  }, [files.data, groupBy, dir, groups.data]);
  const visible = useMemo(() => fileSections.flatMap((x) => (closedSecs.includes(x.key) ? [] : x.items)), [fileSections, closedSecs]);

  const importFiles = async () => {
    const gs = (groups.data || []).filter((g) => g.exts.length);
    const filters = gs.length ? [
      { name: `${ctx.project.name} files (${[...new Set(gs.flatMap((g) => g.exts))].slice(0, 8).map((e) => '.' + e).join(' ')}…)`, extensions: [...new Set(gs.flatMap((g) => g.exts))] },
      ...gs.map((g) => ({ name: g.label, extensions: g.exts })),
      { name: 'All files', extensions: ['*'] },
    ] : undefined;
    const paths = await pickFiles('Choose files to copy into this project', filters);
    if (paths.length) setImporting(paths);
  };

  const onRowClick = (e: React.MouseEvent, f: VFile, i: number) => {
    if (e.ctrlKey || e.metaKey) {
      setMulti((m) => { const n = new Set(m); n.has(f.id) ? n.delete(f.id) : n.add(f.id); return n; });
    } else if (e.shiftKey && selected && visible.length) {
      const a = visible.findIndex((x) => x.id === selected);
      const [s, t] = a < i ? [a, i] : [i, a];
      setMulti(new Set(visible.slice(s, t + 1).map((x) => x.id)));
    } else {
      setMulti(new Set());
      setSelected(f.id);
    }
  };

  const toRef = (f: VFile, abs?: string): FileRef => ({ id: f.id, name: f.name, path: f.path, absPath: abs, projectId: pid, projectName: ctx.project.name, state: f.state, editable: TEXT_EDITABLE(f.kind, f.ext, f.size) });
  const fileMenu = async (e: { clientX: number; clientY: number; preventDefault(): void }, f: VFile) => {
    e.preventDefault();
    const pos = { clientX: e.clientX, clientY: e.clientY, preventDefault() {} };
    const sel = multi.size > 1 && multi.has(f.id) ? (files.data || []).filter((x) => multi.has(x.id)) : [f];
    let abs: string | undefined;
    try { abs = (await call<FileDetail>('files.get', { id: f.id })).absPath; } catch { /* project root unreachable */ }
    menu(pos, fileActions.menuItems(toRef(f, abs), {
      selection: sel.map((x) => toRef(x)),
      onEdit: () => openEditor(f.id, f.name),
      onHistory: () => { setEditingRaw(null); setSelectedRaw(f.id); setHighlightV(''); setTimeout(() => setHighlightV(undefined), 400); },
      onChanged: () => { files.reload(); dirs.reload(); ctx.reload(); },
      extra: [
        // only offered for files marked "changed": on anything else it had nothing to do
        ...(() => {
          const ch = sel.filter((x) => x.changedSinceReview);
          if (!ch.length) return [];
          return [{ label: ch.length > 1 ? `Mark ${ch.length} changed files reviewed` : 'Mark reviewed', icon: <LuCircleCheck />, onClick: async () => {
            if (await act(() => call('files.markReviewed', { ids: ch.map((x) => x.id) }), ch.length > 1 ? `${ch.length} files marked reviewed` : `${ch[0].name} marked reviewed`)) { files.reload(); ctx.reload(); }
          } }];
        })(),
        ...(sel.length === 1 && f.state === 'present' && ['png', 'jpg', 'jpeg', 'webp', 'gif', '3mf'].includes(f.ext)
          ? [{ label: 'Use as the project picture', icon: <LuImage />, onClick: async () => { if (await act(() => call('projects.setThumbnail', { id: pid, thumb: { mode: 'file', fileId: f.id } }), 'Shown on the project card')) ctx.nav.refreshProjects(); } }] : []),
      ],
    }));
  };


  const keyNav = (e: React.KeyboardEvent) => {
    if (!visible.length) return;
    const list = visible;
    const i = list.findIndex((x) => x.id === selected);
    if (e.key === 'ArrowDown') { e.preventDefault(); setSelected(list[Math.min(list.length - 1, i + 1)].id); }
    if (e.key === 'ArrowUp') { e.preventDefault(); setSelected(list[Math.max(0, i - 1)].id); }
    if ((e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) && i >= 0) {
      e.preventDefault();
      const r = (document.querySelector('.filerow.sel') as HTMLElement | null)?.getBoundingClientRect();
      fileMenu({ clientX: (r?.left ?? 200) + 60, clientY: r?.bottom ?? 200, preventDefault() {} }, list[i]);
    }
    if (e.key === 'Enter' && i >= 0 && canEdit(list[i]) && !editing) { e.preventDefault(); openEditor(list[i].id, list[i].name); }
  };

  const renderDir = (n: DirNode, depth: number): React.ReactNode => {
    const open = expanded.has(n.path);
    return (
      <div key={n.path}>
        <div className={cx('tnode', dir === n.path && 'on')} style={{ paddingLeft: 6 + depth * 12 }} onClick={() => setDir(n.path)} onDoubleClick={() => setExpanded((e) => { const x = new Set(e); open ? x.delete(n.path) : x.add(n.path); return x; })}>
          {n.children.length ? <span onClick={(e) => { e.stopPropagation(); setExpanded((ex) => { const x = new Set(ex); open ? x.delete(n.path) : x.add(n.path); return x; }); }}>{open ? <LuChevronDown /> : <LuChevronRight />}</span> : <span style={{ width: 14 }} />}
          {open && n.children.length ? <LuFolderOpen className="folder" /> : <LuFolder className="folder" />}
          <span style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>{n.name}</span><span className="count">{n.files}</span>
        </div>
        {open && n.children.map((c) => renderDir(c, depth + 1))}
      </div>
    );
  };

  return (
    <div className="split">
      <div className="pane side" style={{ width: tree.width, flex: 'none', display: full ? 'none' : undefined }}>
        <div className="panehead"><h3 className="grow">Folders</h3>
          <button className="btn sm" onClick={importFiles} title="Copy files into this folder (or drag files onto the window)"><LuUpload /> Import</button>
        </div>
        <div className="tree">{renderDir(root, 0)}</div>
      </div>
      {importing && <ImportDialog projectId={pid} paths={importing} initialDir={dir} onClose={() => setImporting(null)} onDone={() => { ctx.scan(true); }} />}
      {!full && tree.handle}
      <div className="pane" style={{ width: listW.width, flex: 'none', borderRight: '1px solid var(--line)', display: full ? 'none' : 'flex', flexDirection: 'column' }}>
        <div className="panehead" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6, background: 'var(--bg0)', position: 'relative', zIndex: 5 }}>
          {(groups.data || []).length > 0 && (
            <div className="chips">
              <button className={cx('chip', group === 'all' && 'on')} onClick={() => setGroup('all')}>All files <span>{ctx.project.fileCount}</span></button>
              {groups.data!.filter((g) => g.count > 0 || group === g.id).map((g) => <button key={g.id} className={cx('chip', group === g.id && 'on')} onClick={() => setGroup(g.id)} title={`${g.hint ? g.hint + ': ' : ''}${(g.found || []).map((f) => `${f.ext ? '.' + f.ext : '(no extension)'} ${f.count}`).join(' · ')}`}>{g.label} <span>{g.count}</span></button>)}
            </div>
          )}
          <div className="row">
            <div className="searchinput grow" style={{ width: 'auto' }}><LuSearch /><input className="input" placeholder="Search files…" value={query} onChange={(e) => setQuery(e.target.value)} aria-label="Search files" /></div>
            <Dropdown label="Filter" icon={<LuFilter />} badge={(show !== 'all' ? 1 : 0) + (kind ? 1 : 0) + (groupBy !== 'none' ? 1 : 0) || undefined} align="right" sections={[
              { title: 'Show', items: ([['all', 'All files'], ['changed', 'Changed since reviewed'], ['undocumented', 'Without notes'], ['missing', 'Missing from disk'], ['deleted', 'Deleted (restorable)']] as const).map(([k, l]) => ({ key: k, label: l, checked: show === k, onSelect: () => setShow(k) })) },
              ...(!(groups.data || []).length ? [{ title: 'Type', items: KINDS.map((k) => ({ key: k, label: k, checked: kind === k, onSelect: () => setKind(kind === k ? '' : k) })) }] : []),
              { title: 'Group by', items: GROUP_BYS.map(([k, l]) => ({ key: 'g' + k, label: l, checked: groupBy === k, onSelect: () => setGroupBy(k) })) },
            ]} />
          </div>
          <div className="small dim">{files.data ? `${files.data.length}${files.data.length >= 5000 ? '+' : ''} ${files.data.length === 1 ? 'file' : 'files'}${dir ? ` in ${dir}/` : ''}${exts ? ' (filtered by type)' : ''}` : 'Loading…'}{multi.size > 1 && ` · ${multi.size} selected`}</div>
        </div>
        <div style={{ overflow: 'auto', flex: 1 }} tabIndex={0} onKeyDown={keyNav}>
          {files.data && files.data.length > 0 && <div className="filehead" role="row">
            <span />
            {([['name', 'Name', 'left'], ['size', 'Size', 'right'], ['changed', 'Modified', 'right']] as const).map(([k, l, al]) => {
              const on = sort === k;
              return (
                <button key={k} role="columnheader" aria-sort={on ? ((k === 'name') !== reverse ? 'ascending' : 'descending') : 'none'} className={cx('fh', on && 'on', al)}
                  title={on ? (reverse ? 'Click to go back to folder order' : 'Click to reverse') : `Sort by ${l.toLowerCase()}`} onClick={() => sortBy(k)}>
                  {l}{on && ((k === 'name') !== reverse ? <LuArrowUp size={12} /> : <LuArrowDown size={12} />)}
                </button>
              );
            })}
          </div>}
          {fileSections.map((sec) => <Fragment key={sec.key}>
            {sec.label && <button className="filesec" aria-expanded={!closedSecs.includes(sec.key)} onClick={() => setClosedSecs((c) => (c.includes(sec.key) ? c.filter((x) => x !== sec.key) : [...c, sec.key]))}>
              {closedSecs.includes(sec.key) ? <LuChevronRight /> : <LuChevronDown />}<span className={cx('grow', groupBy !== 'type' && 'mono')}>{sec.label}</span><span className="count">{sec.items.length}</span>
            </button>}
            {!closedSecs.includes(sec.key) && sec.items.map((f) => { const i = visible.indexOf(f); return (
            <div key={f.id} data-fid={f.id} className={cx('filerow', (selected === f.id || multi.has(f.id)) && 'sel', f.state !== 'present' && 'missing')}
              onClick={(e) => onRowClick(e, f, i)} onDoubleClick={() => f.state === 'present' && isTauri && call<FileDetail>('files.get', { id: f.id }).then((d) => openPath(d.absPath)).catch((e) => toast(e.message, 'error'))}
              onContextMenu={(e) => fileMenu(e, f)}>
              <KindIcon kind={f.kind} />
              <div style={{ minWidth: 0 }}>
                <div className="fname" title={f.path}>{f.name} {f.versions > 0 && <span className="badge" title={`${f.versions} stored version${f.versions === 1 ? '' : 's'}`}>v{f.versions}</span>} {f.changedSinceReview && <span className="badge warn" title="Changed outside Mothball since last reviewed">changed</span>} {f.state === 'missing' && <span className="badge bad">missing</span>}</div>
                <div className="fpurpose">{f.purpose || (() => { const rel = dir ? f.path.slice(dir.length + 1) : f.path; return rel !== f.name && groupBy !== 'folder' ? rel : ''; })()}</div>
              </div>
              <span className="small dim" style={{ textAlign: 'right' }}>{bytes(f.size)}</span>
              <span className="small dim" style={{ textAlign: 'right' }}>{ago(f.lastChanged)}</span>
            </div>
          ); })}
          </Fragment>)}
          {files.data && !files.data.length && <Empty icon={<LuFileQuestion />} title={ctx.project.fileCount ? 'No files match' : 'No files yet'}>
            {ctx.project.fileCount > 0 && exts && <button className="btn sm" onClick={() => setGroup('all')}>Show all files</button>}
            {!ctx.project.fileCount && <p>{ctx.project.mode === 'managed' ? 'Import files or drag them onto the window.' : 'Click Rescan to index the folder.'}</p>}
          </Empty>}
        </div>
      </div>
      {!full && listW.handle}
      <div className="pane grow filepane">
        {(tabs.length > 0) && (
          <div className="edtabs" role="tablist" aria-label="Open files">
            {selected && (!editing || !tabs.some((t) => t.id === selected)) && (
              <button role="tab" aria-selected={!editing} className={cx('edtab', 'info', !editing && 'on')} onClick={() => setEditingRaw(null)} title="Notes and details of the selected file">
                <LuInfo /><span>{files.data?.find((f) => f.id === selected)?.name || 'File'}</span>
              </button>
            )}
            {tabs.map((t) => (
              <div key={t.id} role="tab" aria-selected={editing === t.id} className={cx('edtab', editing === t.id && 'on')} title={t.name}
                onClick={() => openEditor(t.id)} onAuxClick={(e) => { if (e.button === 1) closeTab(t.id); }}>
                <span>{t.name}</span>
                {dirtyTabs.has(t.id) ? <span className="dirty-dot" title="Unsaved changes" /> : null}
                <button className="edtab-x" aria-label={`Close ${t.name}`} title="Close" onClick={(e) => { e.stopPropagation(); closeTab(t.id); }}><LuX /></button>
              </div>
            ))}
          </div>
        )}
        {tabs.map((t) => (
          <div key={'ed' + t.id} className="edslot" style={{ display: editing === t.id ? undefined : 'none' }}>
            <EditorPane fileId={t.id} ctx={ctx} gotoLine={gotoLine?.fileId === t.id ? gotoLine : undefined}
              onDirty={(d) => { markDirty(t.id, t.name, d, ctx.project.id); setDirtyTabs((s0) => { if (s0.has(t.id) === d) return s0; const n = new Set(s0); if (d) n.add(t.id); else n.delete(t.id); return n; }); }}
              wide={full} onToggleWide={toggleWide}
              onClose={() => closeTab(t.id)}
              onDetails={() => { setEditingRaw(null); setSelectedRaw(t.id); }}
              onSaved={() => { files.reload(); ctx.reload(); }} />
          </div>
        ))}
        {editing ? null
          : selected ? <div className="panescroll"><FileDetailPanel key={selected} fileId={selected} ctx={ctx} highlightVersion={highlightV} onEdit={() => openEditor(selected)} onChanged={() => { files.reload(); ctx.reload(); }} /></div>
          : <Empty icon={<LuPencil />} title="Select a file">Pick a file to see what it does, add notes and warnings, link related scripts, notes and bugs, and browse its history.</Empty>}
      </div>
    </div>
  );
}

