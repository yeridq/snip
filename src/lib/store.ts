import { useSyncExternalStore } from "react";

import type { AudioLevels, RecordingState, ReplayState } from "./types";

/** A value outside React that components can read and follow. Used for state that ticks (the recording timer), so
 * only what shows it renders again. */
export function createStore<T>(initial: T) {
  let value = initial;
  const subs = new Set<() => void>();
  return {
    get: () => value,
    set(next: T) {
      if (Object.is(next, value)) return;
      value = next;
      subs.forEach((f) => f());
    },
    subscribe(f: () => void) {
      subs.add(f);
      return () => {
        subs.delete(f);
      };
    },
  };
}

export type Store<T> = ReturnType<typeof createStore<T>>;

export function useStore<T>(s: Store<T>): T {
  return useSyncExternalStore(s.subscribe, s.get, s.get);
}

/** One plain value derived from a store (a boolean, a string): renders again only when that value changes, not on
 * every tick of the store. */
export function useStoreValue<T, V extends string | number | boolean | null>(s: Store<T>, pick: (v: T) => V): V {
  const read = () => pick(s.get());
  return useSyncExternalStore(s.subscribe, read, read);
}

export const recordingStore = createStore<RecordingState>({
  active: false,
  startedMs: null,
  elapsedMs: 0,
  micMuted: false,
  path: null,
});

/** Instant replay, as the backend last reported it; null until it has (or when it can't say). Ticks once a second
 * while the buffer runs. */
export const replayStore = createStore<ReplayState | null>(null);

/** Live PC audio and microphone levels while Settings → Audio is open. */
export const audioLevelsStore = createStore<AudioLevels>({ system: null, mic: null });

/** prefers-reduced-motion, read at the moment something moves. */
export const stillness = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
