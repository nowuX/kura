import { load, save } from "./preference";

/** How loud videos play. */
export interface Sound {
  /** From 0 to 1. */
  volume: number;
  isMuted: boolean;
}

export interface SoundPreference {
  get(): Sound;
  set(sound: Sound): void;
}

const VOLUME_KEY = "kura.volume";
const MUTED_KEY = "kura.muted";

/**
 * The sound of the last video, which the next one keeps: stored on this device,
 * like the other preferences, and followed by the other tabs. Full volume and
 * not muted store nothing.
 */
export function createSoundPreference(): SoundPreference {
  let current = read();
  window.addEventListener("storage", ({ key }) => {
    // A null key means another tab cleared the whole storage.
    if (key === VOLUME_KEY || key === MUTED_KEY || key === null) {
      current = read();
    }
  });
  return {
    get: () => current,
    set(sound) {
      current = sound;
      save(VOLUME_KEY, sound.volume === 1 ? null : String(sound.volume));
      save(MUTED_KEY, sound.isMuted ? "true" : null);
    },
  };
}

function read(): Sound {
  const stored = load(VOLUME_KEY)?.trim() ?? "";
  const volume = stored === "" ? 1 : Number(stored);
  return {
    volume: volume >= 0 && volume <= 1 ? volume : 1,
    isMuted: load(MUTED_KEY) === "true",
  };
}

export const soundPreference = createSoundPreference();
