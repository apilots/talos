import i18n from "i18next";
import { initReactI18next } from "react-i18next";

import { defaultLocale, resources } from "./resources";

void i18n.use(initReactI18next).init({
  resources,
  lng: defaultLocale,
  fallbackLng: defaultLocale,
  interpolation: {
    escapeValue: false,
  },
  defaultNS: "common",
  ns: [
    "agents",
    "automation",
    "common",
    "computers",
    "errors",
    "sidebar",
    "chat",
    "tracing",
    "memory",
    "files",
    "webPreview",
    "settings",
    "auth",
    "workspaceDocs",
    "plugins",
    "swarm",
  ],
});

export { i18n };
