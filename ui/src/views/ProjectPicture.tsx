// A project's picture on its card, and choosing another one.
import { useEffect, useRef, useState } from 'react';
import { LuUpload } from 'react-icons/lu';
import { call, pickFiles, type Project } from '../ipc';
import { Modal, useAction, useLoad } from '../components/common';
import { cx } from '../format';

export interface Thumb { src: string; fit?: 'cover' | 'contain'; x?: number; y?: number; zoom?: number; mode?: string; fileId?: string }

// card pictures, fetched once per project (until its files or picture settings change)
export const thumbCache = new Map<string, { key: string; t: Thumb | null }>();
const thumbKey = (p: Project) => `${p.fileCount}:${p.bytes}:${JSON.stringify(p.module?.thumb || p.module?.thumbFileId || '')}`;

export function useThumb(p: Project) {
  const key = thumbKey(p);
  const cached = thumbCache.get(p.id);
  const [t, setT] = useState<Thumb | null | undefined>(cached?.key === key ? cached.t : undefined);
  useEffect(() => {
    const c = thumbCache.get(p.id);
    if (c?.key === key) { setT(c.t); return; }
    let alive = true;
    call<Thumb | null>('projects.thumbnail', { id: p.id })
      .then(async (r) => (r && (r as any).mode !== 'file' && (r as any).mode !== 'custom' && !(await looksUsable(r.src)) ? null : r))
      .then((r) => { thumbCache.set(p.id, { key, t: r }); if (alive) setT(r); }, () => alive && setT(null));
    return () => { alive = false; };
  }, [p.id, key]);
  return t;
}

/** Automatic picks only: skip images that are tiny or almost entirely dark
 *  (a black texture or a menu background makes a card look empty). */
function looksUsable(src: string): Promise<boolean> {
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => {
      if (img.naturalWidth < 96 || img.naturalHeight < 64) return resolve(false);
      try {
        const c = document.createElement('canvas');
        c.width = 32; c.height = 32;
        const g = c.getContext('2d');
        if (!g) return resolve(true);
        g.drawImage(img, 0, 0, 32, 32);
        const d = g.getImageData(0, 0, 32, 32).data;
        let lum = 0, bright = 0, seen = 0;
        for (let i = 0; i < d.length; i += 4) {
          if (d[i + 3] < 16) continue; // transparent pixels don't count
          const l = 0.2126 * d[i] + 0.7152 * d[i + 1] + 0.0722 * d[i + 2];
          lum += l; seen++; if (l > 60) bright++;
        }
        if (!seen) return resolve(false);
        resolve(lum / seen > 28 || bright / seen > 0.08);
      } catch { resolve(true); }
    };
    img.onerror = () => resolve(false);
    img.src = src;
  });
}

export const imgStyle = (t: Thumb): React.CSSProperties => {
  const z = (t.fit || 'cover') === 'cover' ? t.zoom || 1 : 1;
  const at = `${t.x ?? 50}% ${t.y ?? 50}%`;
  return { objectFit: t.fit || 'cover', objectPosition: at, ...(z > 1 ? { transform: `scale(${z})`, transformOrigin: at } : {}) };
};

/** Choose and frame the picture on a project's card. */
export function PictureDialog({ p, onClose, onSaved }: { p: Project; onClose: () => void; onSaved: () => void }) {
  const cur = useLoad(() => call<Thumb | null>('projects.thumbnail', { id: p.id }), [p.id]);
  const cands = useLoad(() => call<{ fileId: string; path: string; ext: string }[]>('projects.thumbnailCandidates', { id: p.id }), [p.id]);
  const [mode, setMode] = useState<string | null>(null);
  const [fileId, setFileId] = useState<string | undefined>(undefined);
  const [src, setSrc] = useState<string | null | undefined>(undefined);
  const [fit, setFit] = useState<'cover' | 'contain'>('cover');
  const [pos, setPos] = useState({ x: 50, y: 50 });
  const [zoom, setZoom] = useState(1);
  const [pics, setPics] = useState<Record<string, string | null>>({});
  const act = useAction();
  const drag = useRef<{ x: number; y: number; px: number; py: number } | null>(null);
  useEffect(() => {
    if (cur.data === undefined || mode !== null) return;
    const t = cur.data;
    setMode(t?.mode || (p.module?.thumb?.mode === 'none' ? 'none' : 'auto'));
    setFileId(t?.fileId); setSrc(t?.src ?? null); setFit(t?.fit || 'cover'); setPos({ x: t?.x ?? 50, y: t?.y ?? 50 }); setZoom(t?.zoom || 1);
  }, [cur.data, mode, p.module]);
  // load candidate previews a few at a time
  useEffect(() => {
    let alive = true;
    (async () => {
      for (const c of cands.data || []) {
        if (!alive) return;
        if (pics[c.fileId] !== undefined) continue;
        const v = await call<string | null>('files.picture', { id: c.fileId }).catch(() => null);
        if (alive) setPics((m) => ({ ...m, [c.fileId]: v }));
      }
    })();
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cands.data]);
  const fromComputer = async () => {
    const f = (await pickFiles('Choose a picture for this project', [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif'] }]))[0];
    if (!f) return;
    const r = await act(() => call<Thumb>('projects.setThumbnail', { id: p.id, thumb: { path: f, fit, x: pos.x, y: pos.y, zoom } }));
    if (r) { setMode('custom'); setFileId(undefined); setSrc(r.src); }
  };
  const save = async () => {
    const thumb: any = { mode, fit, x: Math.round(pos.x), y: Math.round(pos.y), zoom };
    if (mode === 'file') thumb.fileId = fileId;
    // the result is null when the card has no picture, so check for failure explicitly
    const r = await act(() => call('projects.setThumbnail', { id: p.id, thumb }).then(() => true), 'Picture saved');
    if (r) { thumbCache.delete(p.id); onSaved(); }
  };
  const shown = mode === 'none' ? null : src;
  const usable = (cands.data || []).filter((c) => pics[c.fileId] !== null);
  return (
    <Modal wide title={`Picture for ${p.name}`} onClose={onClose} footer={<><button className="btn" onClick={onClose}>Cancel</button><button className="btn primary" disabled={mode === null || (mode === 'file' && !fileId)} onClick={save}>Save</button></>}>
      <div className="picdlg">
        <div>
          <div className={cx('pic-preview', fit === 'cover' && shown && 'draggable')}
            onPointerDown={(e) => { if (fit !== 'cover' || !shown) return; drag.current = { x: e.clientX, y: e.clientY, px: pos.x, py: pos.y }; (e.target as HTMLElement).setPointerCapture(e.pointerId); }}
            onPointerMove={(e) => { const d = drag.current; if (!d) return; const r = (e.currentTarget as HTMLElement).getBoundingClientRect(); setPos({ x: Math.max(0, Math.min(100, d.px - ((e.clientX - d.x) / r.width) * 100 / zoom)), y: Math.max(0, Math.min(100, d.py - ((e.clientY - d.y) / r.height) * 100 / zoom)) }); }}
            onPointerUp={() => { drag.current = null; }}>
            {shown ? <img src={shown} alt="" style={imgStyle({ src: shown, fit, x: pos.x, y: pos.y, zoom })} draggable={false} /> : <div className="small muted" style={{ padding: 20 }}>{mode === 'none' ? 'No picture: the card shows the most recently changed files.' : cur.data === undefined ? 'Loading…' : 'No picture found in this project.'}</div>}
          </div>
          <div className="small dim" style={{ margin: '6px 0' }}>This is how it appears on the dashboard card.{fit === 'cover' && shown ? ' Drag the picture to choose which part shows; zoom in on a large screenshot.' : ''}</div>
          {shown && <div className="row" style={{ flexWrap: 'wrap' }}>
            <div className="seg"><button className={cx(fit === 'cover' && 'on')} onClick={() => setFit('cover')}>Fill the card</button><button className={cx(fit === 'contain' && 'on')} onClick={() => setFit('contain')}>Show the whole picture</button></div>
            {fit === 'cover' && <label className="row small" style={{ gap: 6 }} title="Zoom in on part of a large screenshot">Zoom
              <input type="range" min={1} max={4} step={0.05} value={zoom} onChange={(e) => setZoom(Number(e.target.value))} aria-label="Zoom" style={{ width: 120 }} />
              <span className="dim" style={{ width: 38 }}>{Math.round(zoom * 100)}%</span></label>}
            {fit === 'cover' && <button className="btn sm ghost" onClick={() => { setPos({ x: 50, y: 50 }); setZoom(1); }}>Reset</button>}
          </div>}
        </div>
        <div className="pic-side">
          <div className="pic-options">
            <label className={cx('opcard', mode === 'auto' && 'on')}><input type="radio" checked={mode === 'auto'} onChange={() => { setMode('auto'); setFileId(undefined); call<Thumb | null>('projects.thumbnail', { id: p.id }).then(() => {}); }} />
              <div><b>Automatic</b><div className="small dim">The newest .3mf plate image, else an image named like “cover” or “screenshot”.</div></div></label>
            <label className={cx('opcard', mode === 'none' && 'on')}><input type="radio" checked={mode === 'none'} onChange={() => setMode('none')} />
              <div><b>No picture</b><div className="small dim">Show the most recently changed files instead.</div></div></label>
          </div>
          <div className="row" style={{ margin: '12px 0 6px' }}><b className="grow small">From this project</b><button className="btn sm" onClick={fromComputer}><LuUpload /> Use an image from your computer…</button></div>
          {cands.data && !cands.data.length && <div className="small muted">No images or .3mf files in this project.</div>}
          <div className="pic-grid">
            {usable.map((c) => (
              <button key={c.fileId} className={cx('pic-cand', mode === 'file' && fileId === c.fileId && 'on')} title={c.path}
                onClick={() => { setMode('file'); setFileId(c.fileId); setSrc(pics[c.fileId] || null); }}>
                {pics[c.fileId] ? <img src={pics[c.fileId]!} alt="" /> : <span className="small dim">…</span>}
                <span className="small">{c.path.split('/').pop()}</span>
              </button>
            ))}
          </div>
        </div>
      </div>
    </Modal>
  );
}

