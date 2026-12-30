import { useEffect, useMemo, useState } from 'react';
import { LuSearch, LuFilter, LuX, LuLayoutGrid, LuList, LuPlus, LuFolderOpen, LuStar, LuTriangleAlert, LuHardDrive, LuListTodo, LuChevronDown, LuChevronRight, LuFolderInput, LuPencilLine, LuImage, LuFileCode, LuCircleCheck, LuHistory, LuArrowUp, LuArrowDown, LuGripVertical } from 'react-icons/lu';
import { useGroupOrder, sortGroups, moveGroup, renameInGroupOrder, GROUP_DRAG } from '../groupOrder';
import { call, revealPath, isTauri, type Project } from '../ipc';
import { Dropdown, Empty, ProjectIcon, StatusPill, useAction, useContextMenu, appContextMenu, useLoad, useConfirm, usePrompt } from '../components/common';
import { ago, bytes, cx } from '../format';
import type { Nav } from '../main';
import { Welcome } from './Welcome';
import { typeKeyOf, typeLabel, useTypes } from '../types';
import { PrinterButton, PrinterPanel, fmtMin, usePrinters, usePrintHistory } from './Printers';
import { LuPrinter } from 'react-icons/lu';
import { useThumb, imgStyle, PictureDialog } from './ProjectPicture';

type Sort = 'custom' | 'recent' | 'name' | 'updated' | 'created' | 'size' | 'progress';
const SORTS: [Sort, string][] = [['custom', 'My order (drag cards)'], ['recent', 'Recently opened'], ['updated', 'Latest activity'], ['name', 'Name'], ['created', 'Newest'], ['size', 'Storage used'], ['progress', 'Progress']];

export function Dashboard({ nav, onNew }: { nav: Nav; onNew: () => void }) {
  useTypes(); // re-render when custom type names change
  const [mode, setMode] = useState<'grid' | 'list'>(() => (localStorage.getItem('pv.dash') as any) || 'grid');
  const [status, setStatus] = useState('');
  const [category, setCategory] = useState('');
  const [tag, setTag] = useState('');
  const [text, setText] = useState('');
  // Name by default so cards stay put; the choice is remembered.
  const [sort, setSortRaw] = useState<Sort>(() => (localStorage.getItem('pv.dashSort') as Sort) || 'name');
  const setSort = (s: Sort) => { setSortRaw(s); localStorage.setItem('pv.dashSort', s); };
  const [order, setOrderRaw] = useState<string[]>(() => { try { return JSON.parse(localStorage.getItem('pv.cardOrder') || '[]'); } catch { return []; } });
  const setOrder = (o: string[]) => { setOrderRaw(o); try { localStorage.setItem('pv.cardOrder', JSON.stringify(o)); } catch { /* ignore */ } };
  const [cardDrop, setCardDrop] = useState<{ id: string; after: boolean } | null>(null);
  const [favOnly, setFavOnly] = useState(false);
  const [groupF, setGroupF] = useState<string | null>(null);
  const [collapsed, setCollapsedRaw] = useState<string[]>(() => { try { return JSON.parse(localStorage.getItem('pv.dashCollapsed') || '[]'); } catch { return []; } });
  const toggleCollapsed = (g: string) => setCollapsedRaw((c) => { const n = c.includes(g) ? c.filter((x) => x !== g) : [...c, g]; try { localStorage.setItem('pv.dashCollapsed', JSON.stringify(n)); } catch { /* ignore */ } return n; });
  const [dragOver, setDragOver] = useState<string | null>(null);
  const [pictureFor, setPictureFor] = useState<Project | null>(null);
  const prompt = usePrompt();
  const [attention, setAttention] = useState(false);
  const act = useAction();
  const menu = useContextMenu();
  const confirm = useConfirm();
  const statuses = useLoad(() => call<{ name: string; color: string }[]>('projects.statuses'), [nav.projects.length]);
  const colors = Object.fromEntries((statuses.data || []).map((s) => [s.name, s.color]));
  const allTags = useMemo(() => [...new Set(nav.projects.flatMap((p) => p.tags))].sort(), [nav.projects]);
  const dashStamp = nav.projects.map((p) => `${p.id}:${p.lastScanAt}:${p.fileCount}`).join('|');
  const dash = useLoad(() => call<DashData>('projects.dashboard', { limit: 15 }), [dashStamp]);
  const printers = usePrinters();
  // printed / wanted, for 3D printing projects
  const prints = useLoad(() => (nav.projects.some((p) => p.category === '3d-printing') ? call<Record<string, PrintSum>>('prints.summaries') : Promise.resolve({} as Record<string, PrintSum>)), [dashStamp, printers?.map((p) => `${p.stage}:${p.job}`).join(',')]);
  const [drawer, setDrawer] = useState<null | 'attention' | 'recent' | 'printers'>(null);
  // reload history when a scan lands or a printer's job changes (a print just ended)
  const [printHistory, reloadHistory] = usePrintHistory(`${dashStamp}|${(printers || []).map((p) => `${p.stage}:${p.job}`).join(',')}`);
  const unassigned = printHistory.filter((h) => !h.projectId || h.result === 'unknown').length;
  const attCount = dash.data?.attention.length || 0;

  const list = useMemo(() => {
    const t = text.toLowerCase();
    const out = nav.projects.filter((p) =>
      (groupF === null || p.group === groupF) && (!status || p.status === status) && (!category || typeKeyOf(p.category, p.module) === category) && (!tag || p.tags.includes(tag)) && (!favOnly || p.favorite) &&
      (!attention || (p.staleDocs || 0) + p.pendingReviews + p.missingFiles > 0 || !p.rootAvailable) &&
      (!t || p.name.toLowerCase().includes(t) || p.description.toLowerCase().includes(t)));
    const by: Record<Sort, (a: Project, b: Project) => number> = {
      recent: (a, b) => (b.lastOpenedAt || b.updatedAt) - (a.lastOpenedAt || a.updatedAt),
      name: (a, b) => a.name.localeCompare(b.name),
      updated: (a, b) => (b.latestActivityAt || b.updatedAt) - (a.latestActivityAt || a.updatedAt),
      created: (a, b) => b.createdAt - a.createdAt,
      size: (a, b) => b.bytes - a.bytes,
      progress: (a, b) => b.progress - a.progress,
      custom: (a, b) => { const ia = order.indexOf(a.id), ib = order.indexOf(b.id); return (ia < 0 ? 1e9 : ia) - (ib < 0 ? 1e9 : ib) || a.name.localeCompare(b.name); },
    };
    // in your own order, favorites aren't pulled to the front
    return out.sort((a, b) => (sort === 'custom' ? 0 : Number(b.favorite) - Number(a.favorite)) || by[sort](a, b));
  }, [nav.projects, status, category, tag, text, sort, favOnly, attention, groupF, order]);
  /** Drop one card onto another: it goes before/after it (switching to "My order"), and joins that card's group. */
  const dropOnCard = (dragId: string, target: Project, after: boolean) => {
    if (dragId === target.id) return;
    const ids = list.map((p) => p.id).filter((id) => id !== dragId);
    const at = ids.indexOf(target.id) + (after ? 1 : 0);
    ids.splice(at, 0, dragId);
    const rest = order.filter((id) => !ids.includes(id));
    setOrder([...ids, ...rest]);
    if (sort !== 'custom') setSort('custom');
    const dragged = nav.projects.find((p) => p.id === dragId);
    if (dragged && dragged.group !== target.group) setGroup([dragId], target.group);
  };
  const groupOrder = useGroupOrder();
  const allGroups = useMemo(() => sortGroups([...new Set(nav.projects.map((p) => p.group).filter(Boolean))], groupOrder), [nav.projects, groupOrder]);
  // a group being dragged, and where it would land (before/after another group's header)
  const [groupDrop, setGroupDrop] = useState<{ key: string; after: boolean } | null>(null);
  // sections: each group (in your order, new ones A→Z), then ungrouped; a flat list when nothing is grouped
  const sections = useMemo(() => {
    if (!allGroups.length) return [{ key: '', label: '', items: list }];
    const out = allGroups.map((g) => ({ key: g, label: g, items: list.filter((p) => p.group === g) })).filter((x) => x.items.length);
    const rest = list.filter((p) => !p.group);
    if (rest.length) out.push({ key: '', label: 'Ungrouped', items: rest });
    return out;
  }, [list, allGroups]);
  const setGroup = async (ids: string[], group: string) => {
    for (const id of ids) await act(() => call('projects.update', { id, patch: { group } }));
    nav.refreshProjects();
  };
  const askGroup = async (p: Project) => {
    const g = await prompt({ title: `Group for “${p.name}”`, label: 'Group name', value: p.group, confirm: 'Save', suggestions: allGroups,
      hint: 'Pick an existing group or type a new name. Leave empty to ungroup.', validate: (v) => (v.trim().length > 60 ? 'At most 60 characters' : null) });
    if (g !== null) setGroup([p.id], g.trim());
  };
  const renameGroup = async (g: string) => {
    const n = await prompt({ title: `Rename group “${g}”`, label: 'New name', value: g, confirm: 'Rename', validate: (v) => (!v.trim() ? 'Enter a name' : v.trim().length > 60 ? 'At most 60 characters' : null) });
    if (n && n.trim() !== g) { renameInGroupOrder(g, n.trim()); setGroup(nav.projects.filter((p) => p.group === g).map((p) => p.id), n.trim()); }
  };
  const ungroupAll = async (g: string) => {
    if (await confirm({ title: `Remove the group “${g}”?`, confirm: 'Remove group', body: <>The projects in it become ungrouped. Nothing else changes.</> })) setGroup(nav.projects.filter((p) => p.group === g).map((p) => p.id), '');
  };
  const activeFilters = [
    favOnly && { key: 'fav', label: 'Favorites', clear: () => setFavOnly(false) },
    groupF !== null && { key: 'g', label: `Group: ${groupF || 'Ungrouped'}`, clear: () => setGroupF(null) },
    attention && { key: 'att', label: 'Needs attention', clear: () => setAttention(false) },
    status && { key: 's', label: `Status: ${status}`, clear: () => setStatus('') },
    category && { key: 'c', label: typeLabel(category), clear: () => setCategory('') },
    tag && { key: 't', label: `#${tag}`, clear: () => setTag('') },
  ].filter(Boolean) as { key: string; label: string; clear: () => void }[];

  const setMode2 = (m: 'grid' | 'list') => { setMode(m); localStorage.setItem('pv.dash', m); };
  const toggleFav = async (p: Project) => { await act(() => call('projects.update', { id: p.id, patch: { favorite: !p.favorite } })); nav.refreshProjects(); };
  const removeProject = async (p: Project) => {
    let deleteFiles = false;
    const managed = p.mode === 'managed';
    const ok = await confirm({
      title: `Remove “${p.name}”?`, danger: true, confirm: 'Remove project',
      body: managed
        ? <>The project, its notes, file documentation and tasks are removed from Mothball. Its files are stored by the app at <span className="mono">{p.rootPath}</span>.</>
        : <>The project, its notes, file documentation and tasks are removed from Mothball. <b>Your folder {p.rootPath} is not touched.</b> Make a backup first if you may want this metadata back.</>,
      checkbox: managed ? {
        label: 'Also delete the project’s files',
        hint: 'The folder goes to the Recycle Bin. Leave this off to keep the files on disk.',
        confirmChecked: 'Remove and delete files',
        onChange: (on) => { deleteFiles = on; },
      } : undefined,
    });
    if (!ok) return;
    await act(() => call('projects.remove', { id: p.id, deleteManagedFiles: deleteFiles }),
      deleteFiles ? 'Project removed; its folder was moved to the Recycle Bin' : 'Project removed');
    nav.refreshProjects();
  };
  const ctx = (e: React.MouseEvent, p: Project) => menu(e, [
    { label: 'Open', icon: <LuFolderOpen />, onClick: () => nav.go({ view: 'project', id: p.id }) },
    { label: 'Open in new tab', onClick: () => nav.go({ view: 'project', id: p.id, newTab: true }) },
    { label: p.favorite ? 'Remove from favorites' : 'Add to favorites', icon: <LuStar />, onClick: () => toggleFav(p) },
    { label: p.group ? 'Change group…' : 'Add to a group…', icon: <LuFolderInput />, onClick: () => askGroup(p) },
    { label: 'Change picture…', icon: <LuImage />, onClick: () => setPictureFor(p) },
    ...(p.group ? [{ label: `Remove from “${p.group}”`, onClick: () => setGroup([p.id], '') }] : []),
    { label: 'Show folder in Explorer', icon: <LuHardDrive />, onClick: () => act(() => revealPath(p.rootPath)), disabled: !isTauri },
    { label: 'Project notes', onClick: () => nav.go({ view: 'project', id: p.id, tab: 'notes' }) },
    { sep: true, label: '' },
    { label: 'Remove from vault…', danger: true, onClick: () => removeProject(p) },
  ]);

  if (!nav.projects.length) {
    return (
      <>
        <Welcome nav={nav} />
      </>
    );
  }

  return (
    <div className="page">
      <div className="toolbar dash-bar">
        <h1 className="dash-title">Projects{nav.projects.length > 0 && <span className="dash-count">{list.length !== nav.projects.length ? `${list.length} of ${nav.projects.length}` : nav.projects.length}</span>}</h1>
        <div className="searchinput"><LuSearch /><input className="input" placeholder="Search projects…" value={text} onChange={(e) => setText(e.target.value)} aria-label="Search projects" /></div>
        <Dropdown label="Filter by" icon={<LuFilter />} badge={activeFilters.length || undefined} sections={[
          { title: 'Show', items: [
            { key: 'all', label: 'All projects', checked: !favOnly && !attention, onSelect: () => { setFavOnly(false); setAttention(false); } },
            { key: 'fav', label: 'Favorites only', checked: favOnly, onSelect: () => setFavOnly(!favOnly) },
            { key: 'att', label: 'Needs attention', hint: 'Missing files, file matches to confirm, notes that may be out of date, or folder offline', checked: attention, onSelect: () => setAttention(!attention) },
          ] },
          ...(allGroups.length ? [{ title: 'Group', items: [...allGroups, ''].map((g) => ({ key: 'g:' + g, label: g || 'Ungrouped', checked: groupF === g, onSelect: () => setGroupF(groupF === g ? null : g) })) }] : []),
          { title: 'Status', items: (statuses.data || []).map((x) => ({ key: x.name, label: x.name, checked: status === x.name, onSelect: () => setStatus(status === x.name ? '' : x.name) })) },
          { title: 'Project type', items: [...new Set(nav.projects.map((p) => typeKeyOf(p.category, p.module)))].map((k) => [k, typeLabel(k)]).sort((a, b) => a[1].localeCompare(b[1])).map(([k, v]) => ({ key: k, label: v, checked: category === k, onSelect: () => setCategory(category === k ? '' : k) })) },
          { title: 'Tag', items: allTags.map((t) => ({ key: t, label: t, checked: tag === t, onSelect: () => setTag(tag === t ? '' : t) })) },
        ]} />
        <Dropdown label={<>Sort: {SORTS.find((x) => x[0] === sort)?.[1]}</>} sections={[{ items: SORTS.map(([k, l]) => ({ key: k, label: l, checked: sort === k, onSelect: () => setSort(k) })) }]} width={200} />
        {activeFilters.map((f) => <span key={f.key} className="fchip">{f.label}<button aria-label={`Remove filter ${f.label}`} onClick={f.clear}><LuX size={12} /></button></span>)}
        {activeFilters.length > 1 && <button className="btn ghost sm" onClick={() => activeFilters.forEach((f) => f.clear())}>Clear all</button>}
        <div className="seg right"><button className={cx(mode === 'grid' && 'on')} onClick={() => setMode2('grid')} title="Grid"><LuLayoutGrid /></button><button className={cx(mode === 'list' && 'on')} onClick={() => setMode2('list')} title="List"><LuList /></button></div>
        <button className={cx('btn icon dash-pop', drawer === 'attention' && 'on', attCount > 0 && 'alert')} title={attCount ? `Needs attention (${attCount})` : 'Needs attention: all clear'} aria-label="Needs attention" onClick={() => setDrawer(drawer === 'attention' ? null : 'attention')}>
          <LuTriangleAlert />{attCount > 0 && <span className="dash-badge">{attCount}</span>}
        </button>
        <PrinterButton printers={printers} unassigned={unassigned} on={drawer === 'printers'} onClick={() => setDrawer(drawer === 'printers' ? null : 'printers')} />
        <button className={cx('btn icon dash-pop', drawer === 'recent' && 'on')} title="Recently changed files" aria-label="Recently changed" onClick={() => setDrawer(drawer === 'recent' ? null : 'recent')}><LuHistory /></button>
        <button className="btn newbtn" onClick={onNew}><LuPlus /> New project</button>
      </div>
      {drawer && <DashDrawer which={drawer} data={dash.data} nav={nav} onClose={() => setDrawer(null)} onShowOnly={() => { setAttention(true); setDrawer(null); }}
        printers={<PrinterPanel printers={printers} history={printHistory} onChanged={() => { reloadHistory(); nav.refreshProjects(); }} nav={nav} />} />}

      {sections.map((sec) => {
        const isCollapsed = !!sec.label && collapsed.includes(sec.key || '\u0000');
        return (
          <section key={sec.key || '\u0000'} className={cx('pgroup', dragOver === (sec.key || '\u0000') && 'drop')}
            onDragOver={(e) => { if (sec.label && e.dataTransfer.types.includes('text/pv-project')) { e.preventDefault(); setDragOver(sec.key || '\u0000'); } }}
            onDragLeave={() => setDragOver(null)}
            onDrop={(e) => { const id = e.dataTransfer.getData('text/pv-project'); setDragOver(null); if (id && sec.label) setGroup([id], sec.key); }}>
            {sec.label && (
              <div className={cx('pgroup-head', sec.key && 'gdrag', groupDrop?.key === sec.key && (groupDrop.after ? 'gdrop-after' : 'gdrop-before'))}
                draggable={!!sec.key} title={sec.key ? 'Drag to move this group' : undefined}
                onDragStart={(e) => { if (!sec.key) return; e.dataTransfer.setData(GROUP_DRAG, sec.key); e.dataTransfer.effectAllowed = 'move'; }}
                onDragOver={(e) => {
                  if (!sec.key || !e.dataTransfer.types.includes(GROUP_DRAG)) return;
                  e.preventDefault(); e.stopPropagation();
                  const r = e.currentTarget.getBoundingClientRect();
                  const after = e.clientY > r.top + r.height / 2;
                  if (groupDrop?.key !== sec.key || groupDrop.after !== after) setGroupDrop({ key: sec.key, after });
                }}
                onDragLeave={() => setGroupDrop(null)}
                onDrop={(e) => {
                  const g = e.dataTransfer.getData(GROUP_DRAG);
                  if (!g || !sec.key) return;
                  e.preventDefault(); e.stopPropagation();
                  const r = e.currentTarget.getBoundingClientRect();
                  setGroupDrop(null);
                  moveGroup(allGroups, g, sec.key, e.clientY > r.top + r.height / 2);
                }}
                onDragEnd={() => setGroupDrop(null)}
                onContextMenu={(e) => sec.key && menu(e, [
                { label: 'Rename group…', icon: <LuPencilLine />, onClick: () => renameGroup(sec.key) },
                ...(allGroups.indexOf(sec.key) > 0 ? [{ label: 'Move group up', icon: <LuArrowUp />, onClick: () => moveGroup(allGroups, sec.key, allGroups[allGroups.indexOf(sec.key) - 1], false) }] : []),
                ...(allGroups.indexOf(sec.key) < allGroups.length - 1 ? [{ label: 'Move group down', icon: <LuArrowDown />, onClick: () => moveGroup(allGroups, sec.key, allGroups[allGroups.indexOf(sec.key) + 1], true) }] : []),
                { label: 'Remove group (ungroup its projects)…', onClick: () => ungroupAll(sec.key) },
              ])}>
                {sec.key ? <LuGripVertical className="ggrip" aria-hidden="true" /> : <span className="ggrip" aria-hidden="true" />}
                <button className="btn ghost sm" aria-expanded={!isCollapsed} onClick={() => toggleCollapsed(sec.key || '\u0000')}>{isCollapsed ? <LuChevronRight /> : <LuChevronDown />} <b>{sec.label}</b> <span className="dim">{sec.items.length}</span></button>
                {sec.key && <button className="btn ghost sm icon" title="Rename group" onClick={() => renameGroup(sec.key)}><LuPencilLine /></button>}
              </div>
            )}
            {!isCollapsed && (<>
      {mode === 'grid' ? (
        <div className="pgrid">
          {sec.items.map((p) => (
            <ProjectCard key={p.id} p={p} prints={prints.data?.[p.id]} colors={colors} onOpen={(newTab) => nav.go({ view: 'project', id: p.id, newTab })} onMenu={(e) => ctx(e, p)} onFav={() => toggleFav(p)} onPictureChanged={nav.refreshProjects}
              dropSide={cardDrop?.id === p.id ? (cardDrop.after ? 'after' : 'before') : undefined}
              onCardDragOver={(after) => { if (cardDrop?.id !== p.id || cardDrop.after !== after) setCardDrop({ id: p.id, after }); }}
              onCardDrop={(dragId, after) => { setCardDrop(null); dropOnCard(dragId, p, after); }}
              onCardDragEnd={() => setCardDrop(null)} />
          ))}
        </div>
      ) : (
        <table className="list">
          <thead><tr><th style={{ width: 28 }} /><th>Name</th><th>Status</th><th>Category</th><th>Progress</th><th>Files</th><th>Size</th><th>Latest activity</th><th>Created</th></tr></thead>
          <tbody>
            {sec.items.map((p) => (
              <tr key={p.id} className="click" draggable onDragStart={(e) => { e.dataTransfer.setData('text/pv-project', p.id); e.dataTransfer.effectAllowed = 'move'; }} onClick={(e) => nav.go({ view: 'project', id: p.id, newTab: e.ctrlKey || e.metaKey })} onAuxClick={(e) => { if (e.button === 1) nav.go({ view: 'project', id: p.id, newTab: true }); }} onContextMenu={(e) => ctx(e, p)}>
                <td><button className={cx('star', p.favorite && 'on')} onClick={(e) => { e.stopPropagation(); toggleFav(p); }}><LuStar fill={p.favorite ? 'currentColor' : 'none'} /></button></td>
                <td><div className="row"><ProjectIcon category={p.category} icon={p.icon} color={p.color} size={22} /><b>{p.name}</b>{p.tags.slice(0, 3).map((t) => <span className="tag" key={t}>{t}</span>)}</div></td>
                <td><StatusPill status={p.status} colors={colors} /></td><td className="muted">{typeLabel(typeKeyOf(p.category, p.module))}</td>
                <td style={{ width: 110 }}><div className="progress"><div style={{ width: `${p.progress}%` }} /></div></td>
                <td>{p.fileCount}{!p.rootAvailable && <LuTriangleAlert color="var(--bad)" title="Folder not reachable" />}</td><td>{bytes(p.bytes)}</td>
                <td className="muted">{p.latestActivity ? `${p.latestActivity} · ${ago(p.latestActivityAt)}` : '-'}</td><td className="muted">{ago(p.createdAt)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
            </>)}
          </section>
        );
      })}
      {!list.length && <Empty title="No projects match these filters" />}
      {pictureFor && <PictureDialog p={pictureFor} onClose={() => setPictureFor(null)} onSaved={() => { setPictureFor(null); nav.refreshProjects(); }} />}
    </div>
  );
}

const CHANGE_WORD: Record<string, string> = { added: 'added', modified: 'changed', moved: 'moved', restored: 'back', 'restored-version': 'restored', renamed: 'renamed', imported: 'imported' };

interface DashData {
  attention: { projectId: string; name: string; category: string; icon: string; color: string; reasons: { kind: string; text: string; count?: number }[] }[];
  recent: { fileId: string; path: string; name: string; ext: string; present: boolean; change: string; at: number; projectId: string; projectName: string }[];
}

/** Slide-out panel on the right for Needs attention / Recently changed. */
function DashDrawer({ which, data, nav, onClose, onShowOnly, printers }: { which: 'attention' | 'recent' | 'printers'; data?: DashData; nav: Nav; onClose: () => void; onShowOnly: () => void; printers: React.ReactNode }) {
  const title = which === 'attention' ? 'Needs attention' : which === 'recent' ? 'Recently changed' : 'Printers';
  useEffect(() => {
    const k = (e: KeyboardEvent) => { if (e.key === 'Escape') onClose(); };
    window.addEventListener('keydown', k);
    return () => window.removeEventListener('keydown', k);
  }, [onClose]);
  return (
    <>
      <div className="drawer-scrim" onClick={onClose} />
      <aside className="drawer" role="dialog" aria-label={title}>
        <div className="drawer-h">
          {which === 'attention' ? <LuTriangleAlert /> : which === 'recent' ? <LuHistory /> : <LuPrinter />}
          <h2>{title}</h2>
          {which === 'attention' && (data?.attention.length || 0) > 1 && <button className="btn ghost sm" onClick={onShowOnly}>Show only these projects</button>}
          <button className="btn ghost sm icon" onClick={onClose} title="Close (Esc)" aria-label="Close"><LuX /></button>
        </div>
        <div className="drawer-b" onClick={(e) => { if ((e.target as HTMLElement).closest('.ds-row')) setTimeout(onClose, 0); }}>
          {which === 'attention' ? <AttentionList data={data} nav={nav} /> : which === 'recent' ? <RecentList data={data} nav={nav} /> : printers}
        </div>
      </aside>
    </>
  );
}

/** Projects with missing files, offline folders, matches to confirm or stale notes. */
function AttentionList({ data, nav }: { data?: DashData; nav: Nav }) {
  if (!data) return null;
  const fix = (a: DashData['attention'][number]) => {
    const k = a.reasons[0]?.kind;
    nav.go({ view: 'project', id: a.projectId, tab: k === 'staleDocs' || k === 'missing' ? 'files' : 'overview' });
  };
  return data.attention.length ? <>{data.attention.map((a) => (
    <button key={a.projectId} className="ds-row" onClick={() => fix(a)}>
      <ProjectIcon category={a.category} icon={a.icon} color={a.color} size={22} />
      <span className="ds-name">{a.name}</span>
      <span className="ds-why">{a.reasons.map((r) => r.text).join(' · ')}</span>
    </button>
  ))}</> : <div className="ds-empty"><LuCircleCheck /> All clear: no missing files, offline folders or out-of-date notes.</div>;
}

/** Latest file changes across all projects. */
function RecentList({ data, nav }: { data?: DashData; nav: Nav }) {
  if (!data) return null;
  const openFile = (r: DashData['recent'][number]) => nav.go({ view: 'project', id: r.projectId, tab: 'files', focus: r.present ? { type: 'file', id: r.fileId, action: 'reveal', nonce: Date.now() } : undefined });
  return data.recent.length ? <>{data.recent.map((r) => (
    <button key={r.fileId} className="ds-row" onClick={() => openFile(r)} title={`${r.projectName}: ${r.path}`}>
      <LuFileCode className="ds-fi" />
      <span className="ds-name mono">{r.name}</span>
      <span className="ds-why">{r.projectName} · {CHANGE_WORD[r.change] || r.change}</span>
      <span className="ds-when">{ago(r.at)}</span>
    </button>
  ))}</> : <div className="ds-empty">Edits you make to project files, here or in other programs, show up here.</div>;
}

interface PrintSum { want: number; done: number; secondsLeft: number }

/** A project card: its picture (print plate, cover image) or, for code, the file you touched last. */
function ProjectCard({ p, prints, colors, onOpen, onMenu, onFav, onPictureChanged, dropSide, onCardDragOver, onCardDrop, onCardDragEnd }: {
  p: Project; prints?: PrintSum; colors: Record<string, string>; onOpen: (newTab?: boolean) => void; onMenu: (e: React.MouseEvent) => void; onFav: () => void; onPictureChanged: () => void;
  dropSide?: 'before' | 'after'; onCardDragOver: (after: boolean) => void; onCardDrop: (dragId: string, after: boolean) => void; onCardDragEnd: () => void;
}) {
  const thumb = useThumb(p);
  const [picking, setPicking] = useState(false);
  const attention = p.missingFiles + p.pendingReviews + (p.staleDocs || 0);
  return (
    <div className={cx('pcard', p.favorite && 'isfav', dropSide && 'drop-' + dropSide)} style={p.color ? ({ '--pc': p.color } as React.CSSProperties) : undefined}
      tabIndex={0} role="link" aria-label={`Open ${p.name}`}
      draggable onDragStart={(e) => { e.dataTransfer.setData('text/pv-project', p.id); e.dataTransfer.effectAllowed = 'move'; }}
      onDragEnd={onCardDragEnd}
      onDragOver={(e) => { if (!e.dataTransfer.types.includes('text/pv-project')) return; e.preventDefault(); e.stopPropagation(); const r = e.currentTarget.getBoundingClientRect(); onCardDragOver(e.clientX > r.left + r.width / 2); }}
      onDrop={(e) => { const id = e.dataTransfer.getData('text/pv-project'); if (!id) return; e.preventDefault(); e.stopPropagation(); const r = e.currentTarget.getBoundingClientRect(); onCardDrop(id, e.clientX > r.left + r.width / 2); }}
      onClick={(e) => onOpen(e.ctrlKey || e.metaKey)} onAuxClick={(e) => { if (e.button === 1) { e.preventDefault(); onOpen(true); } }} onMouseDown={(e) => { if (e.button === 1) e.preventDefault(); }}
      onKeyDown={(e) => { if (e.key === 'Enter') onOpen(e.ctrlKey || e.metaKey); }} onContextMenu={onMenu}>
      <div className={cx('pc-face', thumb ? 'pic' : 'nopic')}>
        <button className="pc-edit btn sm" title="Change the picture" onClick={(e) => { e.stopPropagation(); setPicking(true); }}><LuImage /> Picture</button>
        {thumb ? <>
            {thumb.fit === 'contain' && <img className="pc-backdrop" src={thumb.src} alt="" aria-hidden />}
            <img className="pc-img" src={thumb.src} alt="" loading="lazy" style={imgStyle(thumb)} />
          </>
          : <>
            <div className="pc-watermark" aria-hidden><ProjectIcon category={p.category} icon={p.icon} color={p.color} size={92} /></div>
            {p.recentFiles?.length ? <div className="pc-recent" title="Most recently changed files">
              <div className="pc-recent-h">Recently changed</div>
              {p.recentFiles.map((r) => {
                const d = r.path.includes('/') ? r.path.slice(0, r.path.lastIndexOf('/') + 1) : '';
                return <div key={r.path} className="pc-rf"><LuFileCode /><span className="pc-file">{r.path.slice(d.length)}</span><span className="pc-dir">{d}</span><span className="pc-when">{ago(r.at)}</span></div>;
              })}
            </div> : <div className="pc-recent"><div className="pc-recent-h">No files yet</div></div>}
          </>}
      </div>
      <div className="pc-body">
        <div className="pc-title">
          <span className="name">{p.name}</span>
          <button className={cx('star', p.favorite && 'on')} onClick={(e) => { e.stopPropagation(); onFav(); }} title={p.favorite ? 'Remove from favorites' : 'Add to favorites'} aria-label="Favorite"><LuStar fill={p.favorite ? 'currentColor' : 'none'} /></button>
        </div>
        {p.description && <div className="pc-desc">{p.description}</div>}
        <div className="pc-meta">
          <span>{typeLabel(typeKeyOf(p.category, p.module), true)}</span>
          <span>{p.fileCount} {p.fileCount === 1 ? 'file' : 'files'}</span>
          <span>{bytes(p.bytes)}</span>
          {p.status !== 'Active' && <StatusPill status={p.status} colors={colors} />}
          {prints && <span title={prints.secondsLeft ? `${fmtMin(Math.round(prints.secondsLeft / 60))} of printing left` : undefined}><LuPrinter size={12} /> {prints.done === prints.want ? 'All printed' : `${prints.done} of ${prints.want} printed`}</span>}
          {p.openTasks > 0 && <span title="Open tasks"><LuListTodo size={12} /> {p.openTasks}</span>}
          {!p.rootAvailable && <span className="pc-warn" title={`Folder not reachable: ${p.rootPath}`}><LuTriangleAlert size={12} /> offline</span>}
          {attention > 0 && <span className="pc-warn" title={[p.missingFiles && `${p.missingFiles} missing`, p.pendingReviews && `${p.pendingReviews} file matches to confirm`, p.staleDocs && `${p.staleDocs} file notes may be out of date`].filter(Boolean).join(' · ')}><LuTriangleAlert size={12} /> Needs attention</span>}
        </div>
        {p.progress > 0 && <div className="pc-progress" title={`${p.progress}% done`}><div style={{ width: `${p.progress}%` }} /></div>}
      </div>
      {picking && <div onClick={(e) => e.stopPropagation()} onContextMenu={(e) => { e.stopPropagation(); appContextMenu(e.nativeEvent); }}><PictureDialog p={p} onClose={() => setPicking(false)} onSaved={() => { setPicking(false); onPictureChanged(); }} /></div>}
    </div>
  );
}

