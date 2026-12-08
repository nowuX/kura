import { Upload } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Logo } from "@/components/logo";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";
import { HeaderSlot } from "./header-slot";
import { Navigation } from "./navigation";

/**
 * What surrounds every signed-in screen. It depends on nothing of the user, so
 * it is also drawn before the session is known, without `upload`
 * nor `account`.
 */
export function Frame({
  upload,
  account,
  children,
}: {
  upload?: ReactNode;
  account?: ReactNode;
  children: ReactNode;
}) {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  return (
    <div className="min-h-dvh md:grid md:grid-cols-[auto_1fr]">
      <Navigation />
      <div className="flex min-h-dvh min-w-0 flex-col pb-[calc(3.5rem+env(safe-area-inset-bottom))] md:pb-0">
        <header className="group/header sticky top-0 z-10 flex h-14 items-center border-b bg-background px-4">
          {/* Hidden, not only covered, while a bar is drawn over it. */}
          <div className="flex flex-1 items-center gap-2 group-has-data-selection-bar/header:invisible">
            <span className="mr-auto flex items-center gap-2 font-medium md:invisible">
              <Logo className="size-8" />
              {m.app_name()}
            </span>
            {upload ?? (
              <Button disabled>
                <Upload aria-hidden />
                {m.upload()}
              </Button>
            )}
            {account ?? (
              <div aria-hidden className="size-9 rounded-full bg-muted" />
            )}
          </div>
          <div ref={setSlot} className="contents" />
        </header>
        <main className="flex flex-1 flex-col p-4">
          <HeaderSlot value={slot}>{children}</HeaderSlot>
        </main>
      </div>
    </div>
  );
}
