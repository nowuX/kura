/** A choice made on this device, kept in `localStorage`. `null` is Automatic. */
export interface Preference<Choice extends string> {
  get(): Choice | null;
  set(choice: Choice | null): void;
  /** Calls `listener` after every change, in this tab or another. */
  subscribe(listener: () => void): () => void;
}

/**
 * Opens the preference stored under `key`. A stored value that is not one of
 * `choices` counts as Automatic. Where the browser blocks storage the choice
 * lasts until the page closes.
 */
export function createPreference<Choice extends string>(
  key: string,
  choices: readonly Choice[],
): Preference<Choice> {
  const listeners = new Set<() => void>();
  const parse = (stored: string | null) =>
    choices.find((choice) => choice === stored) ?? null;
  const notify = () => {
    for (const listener of listeners) {
      listener();
    }
  };

  let current = parse(load(key));

  window.addEventListener("storage", (event) => {
    // A null key means another tab cleared the whole storage.
    if (event.key === key || event.key === null) {
      current = parse(event.newValue);
      notify();
    }
  });

  return {
    get: () => current,
    set(choice) {
      current = choice;
      save(key, choice);
      notify();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

export function load(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function save(key: string, value: string | null) {
  try {
    if (value === null) {
      localStorage.removeItem(key);
    } else {
      localStorage.setItem(key, value);
    }
  } catch {
    // Blocked or full: the choice stays in memory.
  }
}
