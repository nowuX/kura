import { WifiOff } from "lucide-react";
import { useStore } from "@/lib/store";
import { m } from "@/paraglide/messages";
import { connection } from "./connection";

/** Over the screen, so nothing moves when it comes and goes. */
export function OfflineNotice() {
  const { isOffline } = useStore(connection);
  return (
    <div
      role="status"
      className="pointer-events-none fixed inset-x-0 top-16 z-20 flex justify-center px-4"
    >
      {isOffline && (
        <p className="flex items-center gap-2 rounded-full border bg-popover px-4 py-2 text-popover-foreground text-sm shadow-md">
          <WifiOff aria-hidden className="size-4" />
          {m.offline()}
        </p>
      )}
    </div>
  );
}
