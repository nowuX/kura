import { createContext } from "react";

/**
 * The top bar's place for a bar drawn over it (the selection bar), null
 * until the top bar is drawn.
 */
export const HeaderSlot = createContext<HTMLElement | null>(null);
