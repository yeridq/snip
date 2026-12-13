import type { Settings } from "./types";

/** The audio tracks a new recording gets with these settings, in file order. A combined track only makes sense when
 * both sources are on, so it is listed only then (see the report: the contract does not say what the recorder does
 * with `mixedTrack` and a single source). */
export function trackPlan(s: Settings): string[] {
  const pc = s.record.systemAudio.enabled;
  const mic = s.record.mic.enabled;
  const out: string[] = [];
  if (pc && mic && s.record.mixedTrack) out.push("PC + Mic");
  if (pc) out.push("PC audio");
  if (mic) out.push("Mic");
  return out;
}
