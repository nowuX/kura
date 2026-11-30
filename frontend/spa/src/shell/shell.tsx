import { Outlet } from "@tanstack/react-router";
import { Upload } from "lucide-react";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";
import { AccountMenu } from "./account-menu";
import { Navigation } from "./navigation";

/** What surrounds every signed-in screen. */
export function Shell() {
  return (
    <div className="min-h-dvh md:grid md:grid-cols-[auto_1fr]">
      <Navigation />
      <div className="flex min-w-0 flex-col pb-[calc(3.5rem+env(safe-area-inset-bottom))] md:pb-0">
        <header className="sticky top-0 z-10 flex h-14 items-center gap-2 border-b bg-background px-4">
          <span className="mr-auto font-medium md:invisible">
            {m.app_name()}
          </span>
          <Button disabled>
            <Upload aria-hidden />
            {m.upload()}
          </Button>
          <AccountMenu />
        </header>
        <main className="flex flex-1 flex-col p-4">
          <Outlet />
        </main>
      </div>
    </div>
  );
}
