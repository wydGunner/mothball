// The built-in text editor of the Files tab.
import { useEffect, useRef, useState } from 'react';
import { CodeEditor } from '../components/CodeEditor';
import type { EditorHandle, TextSel } from '../../editor/api';
import {
  LuTriangleAlert,
  LuSave, LuArrowLeft, LuMaximize2, LuMinimize2, LuShieldCheck } from 'react-icons/lu';
import { call, type FileDetail } from '../ipc';
import { Empty, useConfirm, useContextMenu, useLoad, useToast } from '../components/common';
import { SmartSaveDialog, changedLines, getLargeThreshold, getSaveMode, type SmartSaveChoice } from './SmartSave';
import type { ProjectCtx } from './Project';

export const SCRIPT_EXTS = new Set(['gsc', 'csc', 'gsh', 'lua']);

export function EditorPane({ fileId, ctx, onClose, onDetails, onSaved, onDirty, wide, onToggleWide, gotoLine }: { fileId: string; ctx: ProjectCtx; onClose: () => void; onDetails: () => void; onSaved: () => void; onDirty: (d: boolean) => void; wide: boolean; onToggleWide: () => void; gotoLine?: { line: number; nonce: number; sel?: TextSel } }) {
  const doc = useLoad(() => call<any>('files.readText', { id: fileId }), [fileId]);
  const info = useLoad(() => call<FileDetail>('files.get', { id: fileId }), [fileId]);
  const [text, setText] = useState<string | null>(null);
  const [sha, setSha] = useState<string>('');
  const [saved, setSaved] = useState<string>('');
  const [saving, setSaving] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const latest = useRef({ text, sha, saved });
  latest.current = { text, sha, saved };
  useEffect(() => { if (doc.data && text === null) { setText(doc.data.text); setSaved(doc.data.text); setSha(doc.data.sha256); } }, [doc.data, text]);
  const dirty = text !== null && text !== saved;
  useEffect(() => { onDirty(dirty); }, [dirty, onDirty]);
  useEffect(() => {
    const warn = (e: BeforeUnloadEvent) => { if (latest.current.text !== latest.current.saved) { e.preventDefault(); e.returnValue = ''; } };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, []);

  const [smart, setSmart] = useState(false);
  const edHandle = useRef<EditorHandle | null>(null);
  // keep typing after the Smart Save dialog closes
  const refocus = () => setTimeout(() => edHandle.current?.focus(), 0);
  // jump to a line once the editor exists (from search, go-to-definition, the function list)
  const pendingLine = useRef<{ line: number; sel?: TextSel } | null>(null);
  useEffect(() => {
    if (!gotoLine) return;
    if (edHandle.current) edHandle.current.revealLine(gotoLine.line, gotoLine.sel); else pendingLine.current = { line: gotoLine.line, sel: gotoLine.sel };
  }, [gotoLine]);
  const menu = useContextMenu();
  const isScript = SCRIPT_EXTS.has((info.data?.ext || doc.data?.path?.split('.').pop() || '').toLowerCase());
  const openDef = (d: { fileId: string; line: number }) => {
    if (d.fileId === fileId) edHandle.current?.revealLine(d.line);
    else ctx.nav.go({ view: 'project', id: ctx.project.id, tab: 'files', focus: { type: 'file', id: d.fileId, action: 'edit', line: d.line, nonce: Date.now() } });
  };
  const goToDefinition = async (word: string, qualifier: string) => {
    let defs: any[] = [];
    try { defs = await call<any[]>('symbols.find', { projectId: ctx.project.id, name: word, qualifier }); } catch (e: any) { toast(e.message, 'error'); return; }
    if (!defs.length) { toast(`No function “${word}” is defined in this project's scripts. It may be a built-in engine function or come from another mod.`, 'info'); return; }
    const preferred = qualifier ? defs.filter((d) => { const stem = d.path.replace(/\.[^.]+$/, '').toLowerCase(); const q = qualifier.replace(/\\/g, '/').toLowerCase(); return stem === q || stem.endsWith('/' + q); }) : [];
    if (defs.length === 1 || preferred.length === 1) return openDef(preferred[0] || defs[0]);
    const box = document.querySelector('.editor-pane .panehead')?.getBoundingClientRect();
    menu({ clientX: (box?.left || 300) + 60, clientY: (box?.bottom || 120) + 4, preventDefault() {} },
      defs.slice(0, 20).map((d) => ({ label: `${d.signature} · ${d.path}:${d.line}`, onClick: () => openDef(d) })));
  };
  const hoverCache = useRef(new Map<string, string | null>());
  const hover = async (word: string, qualifier: string) => {
    const k = `${qualifier}::${word}`.toLowerCase();
    if (hoverCache.current.has(k)) return hoverCache.current.get(k)!;
    let text: string | null = null;
    try {
      const defs = await call<any[]>('symbols.find', { projectId: ctx.project.id, name: word, qualifier });
      const lang = /\.lua$/i.test(defs[0]?.path || '') ? 'lua' : 'gsc';
      if (defs.length) text = defs.slice(0, 3).map((d) => '```' + lang + '\n' + d.signature + '\n```\n' + `${d.path}:${d.line}`).join('\n\n') + (defs.length > 3 ? `\n\n…and ${defs.length - 3} more` : '') + '\n\nF12 or Ctrl+click to go there';
    } catch { /* not indexed */ }
    hoverCache.current.set(k, text);
    return text;
  };
  // Ctrl+S: follows the Smart Save setting. Ctrl+Shift+S / button: always the dialog.
  const requestSave = () => {
    const { text: t, saved: s0 } = latest.current;
    if (t === null || t === s0 || saving) return;
    const mode = getSaveMode();
    if (mode === 'ask' || (mode === 'ask-large' && changedLines(s0, t) >= getLargeThreshold())) setSmart(true);
    else if (mode === 'auto') save(undefined, { backupBefore: true, backupAfter: false, name: '', description: '', tags: '' });
    else save();
  };
  const save = async (overwriteSha?: string, backup?: SmartSaveChoice) => {
    const { text: t, sha: expected } = latest.current;
    if (t === null || saving) return;
    setSaving(true);
    try {
      const args = { id: fileId, text: t, expectedSha: overwriteSha || expected, eol: doc.data.eol, bom: doc.data.bom };
      const r: any = backup ? await call('versions.smartSave', { ...args, ...backup }) : await call('files.writeText', args);
      setSha(r.sha256);
      setSaved(t);
      const kept = [r.beforeName && `“${r.beforeName}” (before your edits)`, r.afterName && `“${r.afterName}” (what you saved)`].filter(Boolean);
      toast(backup && (backup.backupBefore || backup.backupAfter)
        ? `Saved with backup${kept.length ? `: ${kept.join(' and ')}` : ''}. See the file’s History`
        : 'Saved. Previous version kept in History', 'success');
      onSaved();
    } catch (e: any) {
      const m = /^CONFLICT:([0-9a-f]{64}):(.*)$/s.exec(e.message);
      if (m) {
        const overwrite = await confirm({ title: 'File changed on disk', confirm: 'Overwrite with my version', danger: true,
          body: <>Another program changed <span className="mono">{doc.data.path}</span> after you opened it. Overwrite it with your version? The other program's version will be kept in History, so nothing is lost. Choose Cancel to keep editing (you can copy your changes, then close and reopen to see the new version).</> });
        if (overwrite) { setSaving(false); return save(m[1], backup); }
      } else toast(e.message, 'error');
    } finally {
      setSaving(false);
    }
  };

  if (doc.error) return (
    <Empty icon={<LuTriangleAlert />} title="Can't edit this file">{doc.error}<button className="btn" onClick={onClose}><LuArrowLeft /> Back</button></Empty>
  );
  if (text === null) return <div className="doc muted">Opening…</div>;
  return (
    <div className="editor-pane">
      <div className="panehead">
        <button className="btn ghost sm" onClick={onDetails} title="Back to file notes"><LuArrowLeft /></button>
        <div className="grow" style={{ minWidth: 110 }}>
          <div className="row" style={{ gap: 6 }}><b>{info.data?.name || doc.data.path.split('/').pop()}</b>{dirty && <span className="dirty-dot" title="Unsaved changes" />}{doc.data.readonly && <span className="badge">read-only</span>}</div>
          <div className="small dim mono" style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{doc.data.path} · {doc.data.eol.toUpperCase()}{doc.data.bom ? ' · BOM' : ''}</div>
        </div>
        <span className="small dim" style={{ minWidth: 0, flexShrink: 2, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={dirty ? 'Unsaved. Ctrl+S to save, Ctrl+Shift+S to save with a backup' : undefined}>{saving ? 'Saving…' : dirty ? 'Unsaved (Ctrl+S to save)' : 'Saved'}</span>
        <button className="btn sm" disabled={!dirty || saving || doc.data.readonly} onClick={() => setSmart(true)} title="Describe the change and keep a named backup (Ctrl+Shift+S)"><LuShieldCheck /> Save with backup…</button>
        <button className="btn ghost sm icon" title={wide ? 'Show file list' : 'Full width'} onClick={onToggleWide}>{wide ? <LuMinimize2 /> : <LuMaximize2 />}</button>
        <button className="btn primary sm" disabled={!dirty || saving || doc.data.readonly} onClick={requestSave}><LuSave /> Save</button>
      </div>
      <CodeEditor value={text} ext={info.data?.ext || doc.data.path.split('.').pop() || ''} readOnly={doc.data.readonly} onChange={setText} onSave={requestSave} onReady={(h) => { edHandle.current = h; if (pendingLine.current) { h.revealLine(pendingLine.current.line, pendingLine.current.sel); pendingLine.current = null; } }}
        onGoToDefinition={isScript ? goToDefinition : undefined} onHover={isScript ? hover : undefined} onSaveWithBackup={() => { if (latest.current.text !== latest.current.saved) setSmart(true); }} />
      {smart && <SmartSaveDialog fileId={fileId} fileName={info.data?.name || doc.data.path.split('/').pop()} projectName={ctx.project.name} projectId={ctx.project.id}
        relDir={doc.data.path.includes('/') ? doc.data.path.slice(0, doc.data.path.lastIndexOf('/')) : ''} linesChanged={changedLines(saved, text)}
        onCancel={() => { setSmart(false); refocus(); }} onSaveNormally={() => { setSmart(false); save().then(refocus); }} onSaveWithBackup={(c) => { setSmart(false); save(undefined, c).then(refocus); }} />}
    </div>
  );
}
