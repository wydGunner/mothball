import { useEffect, useState } from 'react';
import { LuLoaderCircle } from 'react-icons/lu';
import { busySince, progress } from '../ipc';

/**
 * Shown while a request has been running for more than a second: what
 * Mothball is doing and how far along it is, and whether other actions have to
 * wait for it. Without this the app just looks frozen.
 */
export function BusyCard() {
  const [since, setSince] = useState<number | null>(null);
  const [p, setP] = useState<{ label: string; done: number; total: number; background?: boolean } | null>(null);
  useEffect(() => {
    let alive = true;
    const t = setInterval(async () => {
      const s = busySince();
      const slow = s !== null && Date.now() - s > 1000 ? s : null;
      setSince(slow);
      if (slow !== null) { try { const x = await progress(); if (alive) setP(x); } catch { /* keep the last one */ } }
      else setP(null);
    }, 400);
    return () => { alive = false; clearInterval(t); };
  }, []);
  if (since === null) return null;
  const secs = Math.round((Date.now() - since) / 1000);
  const pct = p && p.total > 0 ? Math.min(100, Math.round((p.done / p.total) * 100)) : null;
  return (
    <div className="busycard" role="status" aria-live="polite">
      <LuLoaderCircle className="spin" size={16} />
      <div className="grow">
        <div className="row small"><b>{p?.label || 'Working'}…</b><span className="dim right">{secs}s</span></div>
        {p && p.done > 0 && <div className="dim small">{p.total > 0 ? `${p.done.toLocaleString()} of ${p.total.toLocaleString()} files` : `${p.done.toLocaleString()} files so far`}</div>}
        <div className="progress" style={{ marginTop: 6 }}><div className={pct === null ? 'indet' : undefined} style={pct === null ? undefined : { width: `${pct}%` }} /></div>
        <div className="dim small" style={{ marginTop: 6 }}>{p?.background ? 'You can keep working while this runs.' : 'Other actions wait until this finishes.'}</div>
      </div>
    </div>
  );
}
