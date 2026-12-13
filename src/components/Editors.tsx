import {
  ArrowBendUpLeftIcon, ArrowBendUpRightIcon, ArrowUpRightIcon, CheckIcon, CopyIcon,
  CropIcon, DropHalfIcon, InfoIcon, PlayIcon, RectangleIcon, TextTIcon,
} from "@phosphor-icons/react";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { api } from "@/lib/api";
import type { Capture } from "@/lib/types";
import { SnipBadge } from "./SnipMark";
import { IconButton, OrbButton, PillButton } from "./ui";
import "@/styles/editors.css";

type Props = {
  capture: Capture;
  onCancel: () => void;
  onSaved: (capture: Capture, message: string) => void;
};

function Editor({ title, busy, onCancel, actions, children }: {
  title: string; busy: boolean; onCancel: () => void; actions: ReactNode; children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return (
    <dialog ref={ref} data-snip-modal aria-label={title} className="edit-dialog"
      onCancel={(event) => { event.preventDefault(); if (!busy) onCancel(); }}>
      <header>
        <SnipBadge />
        <h2>{title}</h2>
        <PillButton variant="quiet" size="sm" disabled={busy} onClick={onCancel}>Cancel</PillButton>
        {actions}
      </header>
      {children}
    </dialog>
  );
}

const tools = [
  { name: "Crop", icon: CropIcon, hint: "Drag to keep an area. Undo to restore the edges." },
  { name: "Arrow", icon: ArrowUpRightIcon, hint: "Drag from the tail to the tip of the arrow." },
  { name: "Text", icon: TextTIcon, hint: "Type a label, then click where it belongs." },
  { name: "Blur", icon: DropHalfIcon, hint: "Drag to soften details. Use Redact to cover private information." },
  { name: "Redact", icon: RectangleIcon, hint: "Drag to cover an area with solid black in the saved copy." },
] as const;
type Tool = typeof tools[number]["name"];
type Point = { x: number; y: number };
type Mark = { tool: Tool; start: Point; end: Point; text: string; color: string; size: number };

function drawMark(canvas: HTMLCanvasElement, mark: Mark, preview: boolean) {
  const ctx = canvas.getContext("2d")!;
  const { tool, start: a, end: b, size, color, text } = mark;
  const x = Math.min(a.x, b.x), y = Math.min(a.y, b.y);
  const w = Math.abs(b.x - a.x), h = Math.abs(b.y - a.y);
  if (tool === "Crop" && !preview) {
    const pixels = ctx.getImageData(x, y, w, h);
    canvas.width = w;
    canvas.height = h;
    ctx.putImageData(pixels, 0, 0);
    return;
  }
  ctx.save();
  ctx.fillStyle = ctx.strokeStyle = color;
  ctx.lineWidth = size;
  ctx.lineCap = ctx.lineJoin = "round";
  if (tool === "Arrow") {
    const angle = Math.atan2(b.y - a.y, b.x - a.x);
    const tip = Math.min(size * 4.5, Math.hypot(w, h) * 0.5);
    ctx.shadowColor = "#0009";
    ctx.shadowBlur = size;
    ctx.beginPath();
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
    for (const offset of [0.55, -0.55]) {
      ctx.moveTo(b.x, b.y);
      ctx.lineTo(b.x - tip * Math.cos(angle + offset), b.y - tip * Math.sin(angle + offset));
    }
    ctx.stroke();
  } else if (tool === "Text") {
    ctx.font = '600 ' + Math.round(size * 6) + 'px "Geist Variable", sans-serif';
    ctx.strokeStyle = "rgba(0,0,0,.8)";
    ctx.lineWidth = size * 0.6;
    ctx.textBaseline = "top";
    const left = Math.max(0, Math.min(a.x, canvas.width - ctx.measureText(text).width - size));
    const top = Math.max(0, Math.min(a.y, canvas.height - size * 7));
    ctx.strokeText(text, left, top, canvas.width);
    ctx.fillText(text, left, top, canvas.width);
  } else if (tool === "Redact") {
    ctx.fillStyle = "#000";
    ctx.fillRect(x, y, w, h);
  } else if (tool === "Blur" && !preview) {
    ctx.beginPath();
    ctx.rect(x, y, w, h);
    ctx.clip();
    ctx.filter = "blur(" + Math.max(5, size * 2.5) + "px)";
    ctx.drawImage(canvas, 0, 0);
  } else {
    if (tool === "Crop") {
      ctx.beginPath();
      ctx.rect(0, 0, canvas.width, canvas.height);
      ctx.rect(x, y, w, h);
      ctx.fillStyle = "#0009";
      ctx.fill("evenodd");
    }
    ctx.strokeStyle = "white";
    ctx.lineWidth = Math.max(1, size / 3);
    ctx.setLineDash([size * 2, size]);
    ctx.strokeRect(x, y, w, h);
  }
  ctx.restore();
}

export function QuickEdit({ capture, onCancel, onSaved }: Props) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const base = useRef(document.createElement("canvas"));
  const drag = useRef<{ id: number; point: Point } | null>(null);
  const [image, setImage] = useState<ImageBitmap | null>(null);
  const [tool, setTool] = useState<Tool>("Crop");
  const [color, setColor] = useState("#ff565f");
  const [text, setText] = useState("");
  const labelInput = useRef<HTMLInputElement>(null);
  const [marks, setMarks] = useState<Mark[]>([]);
  const [count, setCount] = useState(0);
  const [size, setSize] = useState(1);
  const [dimensions, setDimensions] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let disposed = false;
    let bmp: ImageBitmap | undefined;
    api.editorImage(capture).then((value) => {
      if (disposed) return value.close();
      bmp = value;
      setImage(value);
    }, () => { if (!disposed) onCancel(); });
    return () => { disposed = true; bmp?.close(); };
  }, [capture.id]);

  function redraw(mark?: Mark) {
    const c = canvas.current!;
    const ctx = c.getContext("2d")!;
    ctx.clearRect(0, 0, c.width, c.height);
    ctx.drawImage(base.current, 0, 0);
    if (mark) drawMark(c, mark, true);
  }

  useLayoutEffect(() => {
    if (!image) return;
    const b = base.current;
    b.width = image.width;
    b.height = image.height;
    b.getContext("2d")!.drawImage(image, 0, 0);
    for (const mark of marks.slice(0, count)) drawMark(b, mark, false);
    const c = canvas.current!;
    c.width = b.width;
    c.height = b.height;
    // Fit the actual canvas box to the stage so pointer coordinates match even on narrow snips.
    c.style.width = `min(100%, ${100 * b.width / b.height}cqh, ${b.width * 2}px)`;
    drag.current = null;
    redraw();
    setDimensions(b.width + " × " + b.height);
  }, [image, count, marks]);

  function point(e: PointerEvent<HTMLCanvasElement>) {
    const c = e.currentTarget, r = c.getBoundingClientRect();
    const at = (v: number, max: number) => Math.min(max, Math.max(0, Math.round(v * max)));
    return { x: at((e.clientX - r.left) / r.width, c.width), y: at((e.clientY - r.top) / r.height, c.height) };
  }
  function mark(start: Point, end: Point): Mark {
    const c = canvas.current!;
    return { tool, start, end, text: text.trim(), color, size: Math.max(2, Math.max(c.width, c.height) / 260) * size };
  }
  function commit(m: Mark) {
    setMarks([...marks.slice(0, count), m]);
    setCount(count + 1);
  }
  async function save(copy: boolean) {
    if (drag.current || busy) return;
    setBusy(true);
    try {
      const edited = await api.saveEditedImage(capture.id, base.current);
      if (copy) {
        try { await api.copyCapture(edited.id); }
        catch { onSaved(edited, "Saved an edited copy"); return; }
      }
      onSaved(edited, copy ? "Saved and copied the edit" : "Saved an edited copy");
    } catch {
      setBusy(false);
    }
  }
  return (
    <Editor title="Edit screenshot" busy={busy} onCancel={onCancel} actions={<>
      <OrbButton size="bar" muted icon={CopyIcon} label="Save & copy" disabled={!count || busy} onClick={() => save(true)} />
      <OrbButton size="bar" icon={CheckIcon} label={busy ? "Saving…" : "Save copy"} disabled={!count || busy} onClick={() => save(false)} />
    </>}>
      <div className="edit-tools" role="group" aria-label="Editing tools">
        <div className="edit-modes">
          {tools.map(({ name, icon: Icon }) => <button key={name} className="interactive edit-action"
            aria-pressed={name === tool} disabled={busy} onClick={() => setTool(name)}>
            <Icon weight={name === tool ? "bold" : "regular"} /> {name}
          </button>)}
        </div>
        <span className="edit-separator" />
        <IconButton label="Undo" disabled={!count || busy} onClick={() => setCount(count - 1)}><ArrowBendUpLeftIcon size={17} /></IconButton>
        <IconButton label="Redo" disabled={count === marks.length || busy} onClick={() => setCount(count + 1)}><ArrowBendUpRightIcon size={17} /></IconButton>
      </div>
      {(tool === "Text" || tool === "Arrow") && (
        <div className="edit-options">
          {tool === "Text" && <input ref={labelInput} autoFocus className="edit-label" aria-label="Label text" maxLength={120}
            placeholder="Type a label" value={text} onChange={e => setText(e.target.value)} />}
          {["#ff565f", "#ffce47", "#65edb0", "#67adff", "#ffffff"].map(c => (
            <button key={c} aria-label={"Color " + c} aria-pressed={color === c}
              onClick={() => setColor(c)} className="edit-color" style={{ background: c }} />
          ))}
          <input aria-label="Stroke size" type="range" min={0.5} max={2} step={0.25} value={size}
            onChange={e => setSize(e.target.valueAsNumber)} />
        </div>
      )}
      <div className="edit-stage edit-image" onKeyDown={e => {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z" && !busy) {
          e.preventDefault();
          setCount(n => Math.min(marks.length, Math.max(0, n + (e.shiftKey ? 1 : -1))));
        }
      }}>
        {!image && <span>Loading…</span>}
        <canvas ref={canvas} tabIndex={0} aria-label="Screenshot canvas" hidden={!image}
          onPointerDown={e => {
            if (!image || busy || e.button !== 0 || drag.current) return;
            e.currentTarget.focus();
            const p = point(e);
            if (tool === "Text") {
              if (text.trim()) commit(mark(p, p));
              else labelInput.current?.focus();
              return;
            }
            drag.current = { id: e.pointerId, point: p };
            e.currentTarget.setPointerCapture(e.pointerId);
          }}
          onPointerMove={e => {
            if (drag.current?.id === e.pointerId) redraw(mark(drag.current.point, point(e)));
          }}
          onPointerUp={e => {
            if (drag.current?.id !== e.pointerId) return;
            const a = drag.current.point, b = point(e);
            drag.current = null;
            if (tool === "Arrow" ? Math.hypot(a.x-b.x, a.y-b.y) > 2 : a.x !== b.x && a.y !== b.y) commit(mark(a,b));
            else redraw();
          }}
          onLostPointerCapture={() => { if (drag.current) { drag.current = null; redraw(); } }} />
      </div>
      <footer className="edit-help">
        <span className="flex items-center gap-2"><InfoIcon size={16} />{tools.find(t => t.name === tool)?.hint}</span>
        <span>{dimensions}</span>
      </footer>
    </Editor>
  );
}

const clock = (ms: number) => {
  const sec = Math.floor(ms / 1000);
  return Math.floor(sec / 60) + ":" + String(sec % 60).padStart(2, "0") + "." + String(Math.floor(ms / 10) % 100).padStart(2, "0");
};

export function TrimClip({ capture, tracks, onCancel, onSaved, children }: Props & {
  tracks: number[] | null; children: ReactNode;
}) {
  const stage = useRef<HTMLDivElement>(null);
  const [duration, setDuration] = useState(capture.durationMs ?? 0);
  const [start, setStart] = useState(0);
  const [end, setEnd] = useState(duration);
  const [busy, setBusy] = useState(false);
  const [ready, setReady] = useState(false);
  const [position, setPosition] = useState(0);
  const changed = start !== 0 || end !== duration;
  const min = 100;

  useEffect(() => {
    const video = stage.current!.querySelector("video")!;
    function loaded() {
      const ms = Math.round(video.duration * 1000);
      if (Number.isFinite(ms) && ms > 0) {
        setDuration(ms);
        setEnd(ms);
        setReady(ms > min);
      }
    }
    const failed = () => setReady(false);
    video.addEventListener("durationchange", loaded);
    video.addEventListener("error", failed);
    if (video.readyState >= 1) loaded();
    return () => {
      video.removeEventListener("durationchange", loaded);
      video.removeEventListener("error", failed);
    };
  }, []);

  useEffect(() => {
    const video = stage.current!.querySelector("video")!;
    let frame = 0;
    function follow() {
      const ms = Math.round(video.currentTime * 1000);
      setPosition(ms);
      if (!video.paused) {
        if (ms >= end) { video.pause(); video.currentTime = end / 1000; }
        else frame = requestAnimationFrame(follow);
      }
    }
    function play() {
      if (video.currentTime * 1000 < start || video.currentTime * 1000 >= end - 1) video.currentTime = start / 1000;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(follow);
    }
    const seeked = () => setPosition(Math.round(video.currentTime * 1000));
    video.addEventListener("play", play);
    video.addEventListener("seeked", seeked);
    return () => {
      video.removeEventListener("play", play);
      video.removeEventListener("seeked", seeked);
      cancelAnimationFrame(frame);
    };
  }, [start, end]);

  function move(which: "start" | "end", ms: number) {
    const video = stage.current!.querySelector("video")!;
    video.pause();
    if (which === "start") {
      const value = Math.max(0, Math.min(end - min, ms));
      setStart(value);
      video.currentTime = value / 1000;
    } else {
      const value = Math.min(duration, Math.max(start + min, ms));
      setEnd(value);
      video.currentTime = Math.max(start, value - 1) / 1000;
    }
  }

  function preview() {
    const video = stage.current!.querySelector("video")!;
    video.currentTime = start / 1000;
    void video.play().catch(() => {});
  }

  async function save() {
    setBusy(true);
    stage.current!.querySelector("video")?.pause();
    try {
      const copy = await api.trimCapture(capture.id, start, end, tracks);
      onSaved(copy, "Saved a trimmed copy");
    } catch {
      setBusy(false);
    }
  }

  const percent = (ms: number) => (100 * ms / Math.max(duration, 1)) + "%";
  return (
    <Editor title={capture.clip ? "Trim clip" : "Trim recording"} busy={busy} onCancel={onCancel}
      actions={<OrbButton size="bar" icon={CheckIcon} label={busy ? "Saving…" : "Save copy"}
        disabled={!changed || !ready || busy || end - start < min} onClick={save} />}>
      <div className="edit-stage edit-video" ref={stage}>{children}</div>
      <div className="trim-panel">
        <div className="trim-details">
          <span>In <b>{clock(start)}</b></span>
          <strong>{clock(end - start)} selected</strong>
          <span>Out <b>{clock(end)}</b></span>
        </div>
        <div className="trim-rail" style={{ direction: "ltr" }}>
          <div className="trim-interval" style={{ left: percent(start), right: percent(duration - end) }} />
          <div className="trim-position" style={{ left: percent(position) }} />
          {(["start","end"] as const).map((which) => (
            <input key={which} type="range" className={"trim-" + which}
              disabled={!ready || busy || duration <= min} aria-label={"Trim " + which}
              min={0} max={duration} step={1} value={which === "start" ? start : end}
              aria-valuetext={clock(which === "start" ? start : end)}
              onKeyDown={e => {
                if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
                  e.preventDefault();
                  const delta = e.shiftKey ? 1000 : Math.round(1000 / (capture.fps ?? 30));
                  move(which, e.currentTarget.valueAsNumber + (e.key === "ArrowLeft" ? -delta : delta));
                }
              }}
              onChange={e => move(which, e.target.valueAsNumber)} />
          ))}
        </div>
        <div className="trim-row">
          <OrbButton size="bar" muted label="Preview cut" icon={PlayIcon} disabled={busy || !ready} onClick={preview} />
          <span>{tracks === null ? "All tracks" : tracks.length ? tracks.length + " audio selected" : "Video only"} · Original kept</span>
          <PillButton size="sm" variant="ghost" disabled={!changed || busy} onClick={() => { move("start", 0); setEnd(duration); }}>Reset</PillButton>
        </div>
      </div>
    </Editor>
  );
}
