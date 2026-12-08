import { getRouteApi, Outlet } from "@tanstack/react-router";
import { SelectionContext, useNewSelection } from "@/grid/selection";
import { Timeline } from "@/grid/timeline";
import { m } from "@/paraglide/messages";
import { DropTarget } from "@/uploads/drop-target";

const photos = getRouteApi("/shell/photos");

/** The timeline; the viewer opens over it, keeping the selection. */
export function Photos() {
  const { uploads } = photos.useRouteContext();
  const selection = useNewSelection("timeline");
  return (
    <SelectionContext value={selection}>
      <h1 className="sr-only">{m.nav_photos()}</h1>
      <Timeline />
      <DropTarget uploads={uploads} />
      <Outlet />
    </SelectionContext>
  );
}
