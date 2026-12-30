// The New project dialog.
import { useState } from 'react';
import { LuFolderOpen, LuFolderPlus, LuLink } from 'react-icons/lu';
import { call, pickFolder, type Project } from '../ipc';
import { Modal, useAction, useLoad } from '../components/common';
import { cx, hiddenTypes } from '../format';
import { ImportChoice } from './Welcome';
import { splitKey, withType } from '../types';
import { TypeSelect } from '../components/TypeSelect';

export function NewProjectDialog({ onClose, onCreated }: { onClose: () => void; onCreated: (p: Project) => void }) {
  const [mode, setMode] = useState<'linked' | 'managed'>('linked');
  const [name, setName] = useState('');
  const [desc, setDesc] = useState('');
  const [category, setCategoryRaw] = useState('general');
  const [typeTouched, setTypeTouched] = useState(false);
  const setCategory = (c: string) => setCategoryRaw(c);
  const [status, setStatus] = useState('Active');
  const [path, setPath] = useState('');
  const [copy, setCopy] = useState(false);
  const [busy, setBusy] = useState(false);
  const act = useAction();
  const browse = async () => {
    const p = await pickFolder('Choose the project folder to link');
    if (p) {
      setPath(p);
      if (!name) setName(p.split(/[\\/]/).filter(Boolean).pop() || '');
      const g = await call<{ category: string; subtype?: string } | null>('profiles.guess', { path: p }).catch(() => null);
      const key = g ? (g.subtype ? `${g.category}:${g.subtype}` : g.category) : '';
      if (g && !typeTouched && !hiddenTypes().includes(g.category) && !hiddenTypes().includes(key)) setCategory(key);
    }
  };
  const create = async () => {
    setBusy(true);
    const p = await act(() => call<Project>('projects.create', { name, description: desc, category: splitKey(category).category, module: withType({}, category), status, linkPath: mode === 'linked' && !copy ? path : null, copyFrom: mode === 'linked' && copy ? path : null }));
    if (p) {
      await act(() => call('files.scan', { projectId: p.id }));
      onCreated(p);
    }
    setBusy(false);
  };
  return (
    <Modal title="New project" onClose={onClose} footer={<>
      <button className="btn" onClick={onClose}>Cancel</button>
      <button className="btn primary" disabled={busy || !name.trim() || (mode === 'linked' && !path.trim())} onClick={create}>{busy ? (mode === 'linked' && copy ? 'Copying & indexing…' : 'Creating & indexing…') : 'Create project'}</button>
    </>}>
      <div className="seg" style={{ marginBottom: 14 }}>
        <button className={cx(mode === 'linked' && 'on')} onClick={() => setMode('linked')}><LuLink /> Existing folder</button>
        <button className={cx(mode === 'managed' && 'on')} onClick={() => setMode('managed')}><LuFolderPlus /> Managed project</button>
      </div>
      <p className="muted small" style={{ marginTop: 0 }}>
        {mode === 'linked'
          ? 'Add a folder you already have. Choose below whether to work on it in place or on a copy.'
          : 'Mothball creates a storage folder for this project. Import or drop files into it.'}
      </p>
      {mode === 'linked' && (
        <div className="field"><label>Folder</label>
          <div className="row"><input className="input mono" value={path} onChange={(e) => setPath(e.target.value)} placeholder="D:\Dev\OMEN" /><button className="btn" onClick={browse}><LuFolderOpen /> Browse…</button></div>
        </div>
      )}
      {mode === 'linked' && <ImportChoice copy={copy} onChange={setCopy} />}
      <div className="field"><label>Name</label><input className="input" autoFocus value={name} onChange={(e) => setName(e.target.value)} placeholder="OMEN v2" /></div>
      <div className="field"><label>Description</label><textarea className="input" value={desc} onChange={(e) => setDesc(e.target.value)} rows={2} /></div>
      <div className="grid2">
        <div className="field"><label>Project type</label>
          <TypeSelect value={category} onChange={(k) => { setTypeTouched(true); setCategory(k); }} />
        </div>
        <div className="field"><label>Status</label>
          <select className="input" value={status} onChange={(e) => setStatus(e.target.value)}>{['Planned', 'Active', 'Paused', 'Completed', 'Archived'].map((s) => <option key={s}>{s}</option>)}</select>
        </div>
      </div>
      <TypeFocus category={splitKey(category).category} />
    </Modal>
  );
}

function TypeFocus({ category }: { category: string }) {
  const info = useLoad(() => call<{ groups: { id: string; label: string; exts: string[] }[]; ignores: string; keyExts: string[] }>('profiles.info', { category }), [category]);
  const d = info.data;
  if (!d) return null;
  const ignores = d.ignores.split('\n').filter(Boolean);
  if (!d.groups.length) return <p className="small dim" style={{ margin: 0 }}>All file types are treated equally for this project type.</p>;
  return (
    <div className="typefocus">
      <div className="small muted" style={{ marginBottom: 6 }}>The Files view sorts these into their own groups:</div>
      {d.groups.map((g) => <div key={g.id} className="row small" style={{ gap: 6, padding: '2px 0' }}><b style={{ width: 150, flex: 'none' }}>{g.label}</b><span className="dim mono">{g.exts.slice(0, 8).map((e) => '.' + e).join(' ')}</span></div>)}
      {d.keyExts.length > 0 && <div className="small muted" style={{ marginTop: 8 }}>Earlier versions of project files ({d.keyExts.slice(0, 6).map((e) => '.' + e).join(', ')}{d.keyExts.length > 6 ? '…' : ''}) are kept so you can compare and roll back.</div>}
      {ignores.length > 0 && <div className="small muted" style={{ marginTop: 6 }}>Skipped by default (caches and autosaves): <span className="mono dim">{ignores.slice(0, 6).join('  ')}{ignores.length > 6 ? ' …' : ''}</span>. You can change this per project.</div>}
    </div>
  );
}
