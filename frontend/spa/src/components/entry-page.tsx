import type { ReactNode } from "react";
import { m } from "@/paraglide/messages";
import { LanguageSelector } from "./language-selector";
import { Logo } from "./logo";

/** The card of the login and the setup; the whole width on phones. */
export function EntryPage({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <div className="flex min-h-dvh flex-col">
      <header className="flex justify-end p-4">
        <LanguageSelector />
      </header>
      <main className="flex flex-1 flex-col justify-center sm:items-center sm:p-4">
        <div className="flex w-full flex-col gap-6 p-6 sm:max-w-sm sm:rounded-xl sm:bg-card sm:ring-1 sm:ring-foreground/10">
          <div className="flex flex-col gap-1 text-center">
            <Logo className="mx-auto size-16" />
            <p className="text-2xl font-semibold">{m.app_name()}</p>
            <h1 className="text-muted-foreground">{title}</h1>
          </div>
          {children}
        </div>
      </main>
      <footer className="p-4 text-center text-sm text-muted-foreground">
        <a
          href={__SOURCE_URL__}
          target="_blank"
          rel="noreferrer"
          className="underline-offset-4 hover:underline"
        >
          {m.source_code()}
        </a>
      </footer>
    </div>
  );
}
