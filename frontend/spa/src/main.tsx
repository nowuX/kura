import "./index.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { currentLocale } from "./preferences/language";
import { applyTheme } from "./preferences/theme";
import { Root } from "./Root";

const root = document.getElementById("root");
if (!root) {
  throw new Error("missing #root element in index.html");
}

overwriteGetLocale(currentLocale);
applyTheme();

createRoot(root).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
