import i18n from "i18next";
import { initReactI18next } from "react-i18next";

import zhCommon from "./locales/zh-CN/common.json";
import zhWorkspace from "./locales/zh-CN/workspace.json";
import zhProjectSpace from "./locales/zh-CN/projectSpace.json";
import zhChat from "./locales/zh-CN/chat.json";
import zhContacts from "./locales/zh-CN/contacts.json";
import zhVault from "./locales/zh-CN/vault.json";
import zhImporter from "./locales/zh-CN/importer.json";
import zhOnboarding from "./locales/zh-CN/onboarding.json";
import zhSettings from "./locales/zh-CN/settings.json";
import zhWork from "./locales/zh-CN/work.json";
import zhApps from "./locales/zh-CN/apps.json";
import zhAutomation from "./locales/zh-CN/automation.json";
import zhErrors from "./locales/zh-CN/errors.json";

import enCommon from "./locales/en-US/common.json";
import enWorkspace from "./locales/en-US/workspace.json";
import enProjectSpace from "./locales/en-US/projectSpace.json";
import enChat from "./locales/en-US/chat.json";
import enContacts from "./locales/en-US/contacts.json";
import enVault from "./locales/en-US/vault.json";
import enImporter from "./locales/en-US/importer.json";
import enOnboarding from "./locales/en-US/onboarding.json";
import enSettings from "./locales/en-US/settings.json";
import enWork from "./locales/en-US/work.json";
import enApps from "./locales/en-US/apps.json";
import enAutomation from "./locales/en-US/automation.json";
import enErrors from "./locales/en-US/errors.json";

export const SUPPORTED_LOCALES = ["zh-CN", "en-US"] as const;
export type SupportedLocale = (typeof SUPPORTED_LOCALES)[number];

export const resources = {
  "zh-CN": {
    common: zhCommon,
    workspace: zhWorkspace,
    projectSpace: zhProjectSpace,
    chat: zhChat,
    contacts: zhContacts,
    vault: zhVault,
    importer: zhImporter,
    onboarding: zhOnboarding,
    settings: zhSettings,
    work: zhWork,
    automation: zhAutomation,
    apps: zhApps,
    errors: zhErrors,
  },
  "en-US": {
    common: enCommon,
    workspace: enWorkspace,
    projectSpace: enProjectSpace,
    chat: enChat,
    contacts: enContacts,
    vault: enVault,
    importer: enImporter,
    onboarding: enOnboarding,
    settings: enSettings,
    work: enWork,
    automation: enAutomation,
    apps: enApps,
    errors: enErrors,
  },
} as const;

const LOCALE_STORAGE_KEY = "agent_chat_locale";

function detectInitialLocale(): SupportedLocale {
  try {
    const saved = localStorage.getItem(LOCALE_STORAGE_KEY);
    if (saved === "zh-CN" || saved === "en-US") return saved;
  } catch {
    // ignore
  }
  return "zh-CN";
}

i18n.use(initReactI18next).init({
  resources,
  lng: detectInitialLocale(),
  fallbackLng: "zh-CN",
  defaultNS: "common",
  ns: [
    "common",
    "workspace",
    "projectSpace",
    "chat",
    "contacts",
    "vault",
    "importer",
    "onboarding",
    "settings",
    "work",
    "automation",
    "apps",
    "errors",
  ],
  interpolation: {
    escapeValue: false,
  },
});

export function applyLocale(locale: string): void {
  const next: SupportedLocale = locale === "en-US" ? "en-US" : "zh-CN";
  if (i18n.language !== next) {
    void i18n.changeLanguage(next);
  }
  document.documentElement.lang = next;
  try {
    localStorage.setItem(LOCALE_STORAGE_KEY, next);
  } catch {
    // ignore
  }
}

export default i18n;
