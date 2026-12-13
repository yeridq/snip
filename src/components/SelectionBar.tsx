import { CheckSquareIcon, CopyIcon, DownloadSimpleIcon, FolderSimplePlusIcon, TrashIcon, XIcon } from "@phosphor-icons/react";

import { cn } from "@/lib/format";
import { Chip, OrbButton } from "./ui";

/** The floating bar that rises while anything is selected: the site's ask bar (aurora hairline, the halo hugging it,
 * the light that follows the pointer) carrying what can be done with the selection. */
export function SelectionBar({
  count,
  total,
  leaving,
  busy,
  onSave,
  onSaveTo,
  onCopy,
  onDelete,
  onSelectAll,
  onClear,
}: {
  count: number;
  total: number;
  leaving: boolean;
  busy: boolean;
  onSave: () => void;
  onSaveTo: () => void;
  onCopy: () => void;
  onDelete: () => void;
  onSelectAll: () => void;
  onClear: () => void;
}) {
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-5 z-30 flex justify-center px-4">
      <div
        role="toolbar"
        aria-label={`${count} selected`}
        className={cn("pointer-events-auto relative max-w-full", leaving ? "gfx-pop-out" : "gfx-pop-in")}
      >
        {/* the halo hugging the bar: warm salmon over the top, violet-periwinkle beneath, faint blue lower right */}
        <div aria-hidden className="pointer-events-none absolute inset-0">
          <div className="absolute -top-2 left-0 h-8 w-[62%] rounded-full bg-[#ff8f76] opacity-[0.1] blur-lg" />
          <div className="absolute -top-1 left-[24%] h-5 w-[34%] rounded-full bg-[#ffb9a0] opacity-[0.07] blur-md" />
          <div className="absolute -bottom-2 left-[8%] h-8 w-[65%] rounded-full bg-accent-indigo/40 blur-lg" />
          <div className="absolute -bottom-1.5 right-[6%] h-6 w-[30%] rounded-full bg-accent-blue/25 blur-md" />
          <div className="absolute -inset-[3px] rounded-[23px] bg-[linear-gradient(170deg,rgba(255,143,118,0.16),rgba(255,143,118,0.05)_30%,transparent_52%,rgba(109,124,255,0.3)_80%,rgba(91,141,238,0.38)_100%)] blur-[8px]" />
        </div>

        <div
          className="cg-host stroke-aurora flex items-center gap-1.5 rounded-[20px] bg-sunk-2/85 py-2 pl-4 pr-2 shadow-2xl shadow-black/50 backdrop-blur-xl"
          onPointerMove={(e) => {
            if (e.pointerType !== "mouse") return;
            const el = e.currentTarget;
            const r = el.getBoundingClientRect();
            el.style.setProperty("--cg-x", `${(e.clientX - r.left).toFixed(1)}px`);
            el.style.setProperty("--cg-y", `${(e.clientY - r.top).toFixed(1)}px`);
          }}
        >
          <span aria-hidden className="cg-field pointer-events-none absolute inset-0 rounded-[inherit]">
            <span className="absolute inset-0 overflow-hidden rounded-[inherit]">
              <span className="cg-glow absolute inset-0" />
            </span>
            <span className="cg-rim absolute inset-0 rounded-[inherit]" />
          </span>

          <p className="relative mr-1.5 whitespace-nowrap text-[13px] font-medium tabular-nums text-fg">
            {count} <span className="text-fg-muted">selected</span>
          </p>

          <div className="relative flex items-center gap-1.5">
            <OrbButton
              size="bar"
              label="Save"
              icon={DownloadSimpleIcon}
              onClick={onSave}
              disabled={busy}
              title="Save to the default folder"
            />
            <Chip icon={FolderSimplePlusIcon} label="Save to…" onClick={onSaveTo} disabled={busy} />
            {count === 1 && <Chip icon={CopyIcon} label="Copy" onClick={onCopy} disabled={busy} title="Copy (Ctrl C)" />}
            <Chip
              icon={TrashIcon}
              label="Delete"
              onClick={onDelete}
              disabled={busy}
              title="Delete (Del)"
              tone="risky"
            />
            <span aria-hidden className="mx-1 h-4 w-px bg-white/[0.08]" />
            {count < total && (
              <Chip icon={CheckSquareIcon} label="Select all" onClick={onSelectAll} title="Select all (Ctrl A)" />
            )}
            <button
              type="button"
              onClick={onClear}
              aria-label="Clear selection"
              title="Clear (Esc)"
              className="interactive grid size-8 shrink-0 place-items-center rounded-full text-fg-muted outline-none hover:bg-white/[0.08] hover:text-fg focus-visible:ring-2 focus-visible:ring-white/40"
            >
              <XIcon className="size-4" />
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
