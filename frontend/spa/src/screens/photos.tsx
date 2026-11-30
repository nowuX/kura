import { Outlet } from "@tanstack/react-router";
import { m } from "@/paraglide/messages";

/** The timeline; the viewer opens over it. */
export function Photos() {
  return (
    <>
      <h1 className="sr-only">{m.nav_photos()}</h1>
      <Outlet />
    </>
  );
}
