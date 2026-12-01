import { fileURLToPath } from "node:url";
import { paraglideVitePlugin } from "@inlang/paraglide-js";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { thirdPartyNotices } from "./scripts/notices.ts";

// Whoever runs a modified Kura for others points it to their source (AGPL 13).
const sourceUrl = new URL(
  process.env.KURA_SOURCE_URL || "https://github.com/nowuX/kura",
);
if (!["https:", "http:"].includes(sourceUrl.protocol)) {
  throw new Error(`KURA_SOURCE_URL is not a web address: ${sourceUrl}`);
}

export default defineConfig({
  define: { __SOURCE_URL__: JSON.stringify(sourceUrl.href) },
  plugins: [
    react(),
    tailwindcss(),
    paraglideVitePlugin({
      project: "./project.inlang",
      outdir: "./src/paraglide",
      // The language is resolved by preferences/language.ts. Paraglide's own
      // localStorage strategy stores the automatic language as if it were chosen.
      strategy: ["baseLocale"],
    }),
    thirdPartyNotices(),
  ],
  // The logo is outside this folder.
  server: { fs: { allow: [".", "../../assets"] } },
  resolve: {
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
});
