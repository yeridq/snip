import { useEffect, useState } from "react";
import { PillButton } from "./ui";

export function LaunchIntro({ onDone }: { onDone: () => void }) {
  const [opening, setOpening] = useState(false);

  useEffect(() => {
    const skip = (event: KeyboardEvent) => {
      if (event.key === "Escape" || event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        onDone();
      }
    };
    window.addEventListener("keydown", skip);
    // A stalled decoder must never leave the gallery inaccessible.
    const timer = window.setTimeout(onDone, opening ? 300 : 4200);
    return () => {
      window.removeEventListener("keydown", skip);
      window.clearTimeout(timer);
    };
  }, [opening, onDone]);

  return (
    <div className="launch-intro fixed inset-0 bg-black" data-opening={opening} data-tauri-drag-region>
      {/* Expand from the intro’s final wordmark. */}
      <video className="pointer-events-none size-full object-cover" src="/snip-intro.mp4"
        onLoadedMetadata={event => { event.currentTarget.playbackRate = 2; }}
        autoPlay muted playsInline disablePictureInPicture aria-hidden
        onTimeUpdate={event => { if (event.currentTarget.currentTime >= 5.2) setOpening(true); }}
        onEnded={() => setOpening(true)} onError={onDone} />
      <PillButton variant="ghost" size="sm" className="absolute right-4 bottom-4 bg-black/60! text-white! backdrop-blur-md hover:bg-black/80!"
        onClick={onDone}>Skip intro</PillButton>
    </div>
  );
}
