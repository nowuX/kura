import "./index.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { currentLocale } from "./preferences/language";
import { applyTheme } from "./preferences/theme";
import { configureApi, createQueryClient } from "./query";
import { Root } from "./Root";
import { createAppRouter } from "./router";

const root = document.getElementById("root");
if (!root) {
  throw new Error("missing #root element in index.html");
}

overwriteGetLocale(currentLocale);
applyTheme();
configureApi();

const queryClient = createQueryClient();
createRoot(root).render(
  <StrictMode>
    <Root queryClient={queryClient} router={createAppRouter(queryClient)} />
  </StrictMode>,
);
