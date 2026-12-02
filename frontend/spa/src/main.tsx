import "./index.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { currentLocale } from "./preferences/language";
import { applyTheme } from "./preferences/theme";
import { configureApi, createQueryClient } from "./query";
import { Root } from "./Root";
import { createAppRouter } from "./router";
import { createSession } from "./session";
import { createUploads } from "./uploads/uploads";

const root = document.getElementById("root");
if (!root) {
  throw new Error("missing #root element in index.html");
}

overwriteGetLocale(currentLocale);
applyTheme();

const reactRoot = createRoot(root);
const queryClient = createQueryClient();
const uploads = createUploads(() => session.lost());
const session = createSession(queryClient, () => {
  uploads.stop();
  reactRoot.unmount();
});
configureApi(session.lost);

reactRoot.render(
  <StrictMode>
    <Root
      queryClient={queryClient}
      router={createAppRouter(queryClient, session, uploads)}
    />
  </StrictMode>,
);
