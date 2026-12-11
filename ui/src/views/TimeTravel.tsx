import { useEffect, useState } from 'react';
import { LuHistory, LuChevronLeft, LuChevronRight, LuCornerDownRight, LuCheck } from 'react-icons/lu';
import { call } from '../ipc';
import { useAction, useConfirm, useToast } from '../components/common';

/** Timeline entries that change files: the points you can go back to. */
export const POINT_KINDS = ['files', 'import', 'snapshot', 'version', 'backup', 'project'];

export type TimeTravel = { active: boolean; entryId?: string; at?: number; summary?: string; unavailable?: string[]; older?: { id: string; at: number; summary: string } | null; newer?: { id: string; at: number; summary: string } | null };

export const when = (at: number) => new Date(at).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });

/** Whether a project is showing the past; refreshes when anything changes it. */
export function useTimeTravel(pid: string) {
  const [s, setS] = useState<TimeTravel>({ active: false });
  const load = () => call<TimeTravel>('timeTravel.status', { projectId: pid }).then(setS, () => {});
  useEffect(() => {
    load();
    const on = (e: Event) => { if ((e as CustomEvent).detail === pid) load(); };
    window.addEventListener('pv:timetravel', on);
    return () => window.removeEventListener('pv:timetravel', on);
  }, [pid]);
  return s;
}
const changed = (pid: string) => window.dispatchEvent(new CustomEvent('pv:timetravel', { detail: pid }));

/** Go back to a Timeline entry (or flip to another while already there). */
export function useGoBack(pid: string, onDone?: () => void) {
  const act = useAction();
  const toast = useToast();
  return async (entryId: string, at: number) => {
    const r: any = await act(() => call('timeTravel.go', { projectId: pid, entryId }));
    if (!r) return;
    changed(pid);
    onDone?.();
    const n = r.changed + r.removed;
    const un = r.unavailable.length;
    if (r.errors.length) toast(`Showing ${when(at)}, but ${r.errors.length} file(s) couldn't be put back: ${r.errors.slice(0, 2).join('; ')}`, 'error');
    else toast(`Showing ${when(at)}: ${n} file${n === 1 ? '' : 's'} put back as they were${un ? `. ${un} file${un === 1 ? ' has' : 's have'} no copy from then and stay${un === 1 ? 's' : ''} as now.` : '.'}`, un ? 'info' : 'success');
  };
}

/** The bar shown on every tab while a project shows the past. */
export function TimeTravelBar({ pid, onChange }: { pid: string; onChange: () => void }) {
  const s = useTimeTravel(pid);
  const go = useGoBack(pid, onChange);
  const act = useAction();
  const toast = useToast();
  const confirm = useConfirm();
  if (!s.active || !s.at) return null;
  const back = async () => {
    const r: any = await act(() => call('timeTravel.back', { projectId: pid }));
    if (!r) return;
    changed(pid); onChange();
    if (!r.ok) toast(`Some files couldn't be put back yet (open in another program?): ${r.errors.slice(0, 2).join('; ')}. Close them and click Back to now again.`, 'error');
    else toast(`Back to now. ${r.keptEdits ? `${r.keptEdits} edit${r.keptEdits === 1 ? '' : 's'} you made meanwhile ${r.keptEdits === 1 ? 'was' : 'were'} saved in ${r.keptEdits === 1 ? 'its file' : 'their files'}' history.` : 'Every file is exactly as it was.'}`, 'success');
  };
  const keep = async () => {
    if (!(await confirm({ title: `Make ${when(s.at!)} the current version?`, confirm: 'Keep this version',
      body: <>The project stays as it is now, at <b>{s.summary}</b>, and Mothball records the files as changed back. How things were before you went back is kept for 30 days as a snapshot, so you can still return to it.</> }))) return;
    const r = await act(() => call('timeTravel.keep', { projectId: pid }));
    if (r) { changed(pid); onChange(); toast(`This is now the current version. The newer one is kept for 30 days in Backups.`, 'success'); }
  };
  const un = s.unavailable || [];
  return (
    <div className="ttbar" role="status">
      <LuHistory size={16} className="ttbar-ic" />
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="ttbar-t">Viewing <b>{when(s.at)}</b> <span className="dim ell">· {s.summary}</span></div>
        <div className="small dim">The project folder holds the files from then. Nothing is recorded until you go back to now.{un.length > 0 && <span title={un.join('\n')}> {un.length} file{un.length === 1 ? ' has' : 's have'} no copy from then and stay{un.length === 1 ? 's' : ''} as now.</span>}</div>
      </div>
      <div className="seg">
        <button disabled={!s.older} title={s.older ? `${when(s.older.at)}: ${s.older.summary}` : 'Nothing older'} onClick={() => s.older && go(s.older.id, s.older.at)}><LuChevronLeft size={14} /> Older</button>
        <button disabled={!s.newer} title={s.newer ? `${when(s.newer.at)}: ${s.newer.summary}` : 'This is the newest point'} onClick={() => s.newer && go(s.newer.id, s.newer.at)}>Newer <LuChevronRight size={14} /></button>
      </div>
      <button className="btn sm" onClick={keep} title="Make this the current version"><LuCheck size={14} /> Keep this version</button>
      <button className="btn sm primary" onClick={back}><LuCornerDownRight size={14} /> Back to now</button>
    </div>
  );
}
