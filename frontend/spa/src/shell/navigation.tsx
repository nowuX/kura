import { Link, useMatch } from "@tanstack/react-router";
import { Images } from "lucide-react";
import { Logo } from "@/components/logo";
import { m } from "@/paraglide/messages";

/**
 * The bottom bar on phones, a rail of icons on medium widths and a sidebar on
 * wide ones.
 */
export function Navigation() {
  // A link to "/" does not count as active on the viewer's address.
  const photos = useMatch({ from: "/shell/photos", shouldThrow: false });
  return (
    <nav
      aria-label={m.nav_main()}
      className="fixed inset-x-0 bottom-0 z-10 border-t bg-background pb-[env(safe-area-inset-bottom)] md:sticky md:inset-x-auto md:top-0 md:h-dvh md:w-16 md:border-t-0 md:border-r md:bg-sidebar md:pb-0 lg:w-56"
    >
      <div className="hidden h-14 items-center gap-2 font-medium md:flex md:max-lg:justify-center lg:px-4">
        <Logo className="size-8" />
        <span className="md:max-lg:sr-only">{m.app_name()}</span>
      </div>
      <ul className="flex md:flex-col md:gap-1 md:p-2">
        <li className="flex-1">
          <Link
            to="/"
            title={m.nav_photos()}
            aria-current={photos && "page"}
            className="flex h-14 flex-col items-center justify-center gap-0.5 rounded-lg text-xs text-muted-foreground outline-none focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset aria-[current=page]:text-foreground md:h-11 md:flex-row md:text-sm md:hover:bg-sidebar-accent md:aria-[current=page]:bg-sidebar-accent lg:justify-start lg:gap-3 lg:px-3"
          >
            <Images aria-hidden className="size-5" />
            <span className="md:max-lg:sr-only">{m.nav_photos()}</span>
          </Link>
        </li>
      </ul>
    </nav>
  );
}
