import { createStore } from "@/lib/store";

/** What this tab knows of its event stream. */
export const connection = createStore({
  /** `api` does not answer. */
  isOffline: false,
  /** How many times the stream has opened. */
  opens: 0,
});
