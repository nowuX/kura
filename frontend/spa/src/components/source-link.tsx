import { m } from "@/paraglide/messages";

/** Where the source of this build is (design/licensing.md). */
export function SourceLink() {
  return (
    <a
      href={__SOURCE_URL__}
      target="_blank"
      rel="noreferrer"
      className="underline-offset-4 hover:underline"
    >
      {m.source_code()}
    </a>
  );
}
