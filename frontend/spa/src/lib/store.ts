import { useSyncExternalStore } from "react";

/** A value that tells its listeners when it is replaced. */
export interface Store<Value> {
  get(): Value;
  set(value: Value): void;
  subscribe(listener: () => void): () => void;
}

export function createStore<Value>(initial: Value): Store<Value> {
  const listeners = new Set<() => void>();
  let current = initial;
  return {
    get: () => current,
    set(value) {
      current = value;
      for (const listener of listeners) {
        listener();
      }
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

export function useStore<Value>({ subscribe, get }: Store<Value>): Value {
  return useSyncExternalStore(subscribe, get, get);
}

/** A part of a store's value, redrawing only when that part changes. */
export function useStorePart<Value, Part>(
  { subscribe, get }: Store<Value>,
  part: (value: Value) => Part,
): Part {
  const read = () => part(get());
  return useSyncExternalStore(subscribe, read, read);
}
