import type { ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { I18nextProvider } from "react-i18next";
import App from "./App";
import ComputerUse from "./ComputerUse";
import EvaluationProof from "./EvaluationProof";
import Privacy from "./Privacy";
import Rewind from "./Rewind";
import Schedules from "./Schedules";
import SharedMemory from "./SharedMemory";
import T3Alternative from "./T3Alternative";
import LocalAI from "./LocalAI";
import Teams from "./Teams";
import Terms from "./Terms";
import { createI18n, type Locale, type Messages } from "./i18n";
import WebApp from "./web/App";

export { LOCALES, LOCALE_TAGS, localePath } from "./i18n";

// Keyed by the HTML file in dist/ that each render is injected into, with its `meta.*` key.
const PAGES: Record<string, [keyof Messages["meta"], () => ReactNode]> = {
  "index.html": ["home", () => <App />],
  "t3-code-alternative/index.html": ["t3", () => <T3Alternative />],
  "shared-memory/index.html": ["memory", () => <SharedMemory />],
  "rewind/index.html": ["rewind", () => <Rewind />],
  "schedules/index.html": ["schedules", () => <Schedules />],
  "teams/index.html": ["teams", () => <Teams />],
  "local-ai/index.html": ["localAi", () => <LocalAI />],
  "computer-use/index.html": ["computerUse", () => <ComputerUse />],
  "evaluation-and-proof/index.html": ["proof", () => <EvaluationProof />],
  "privacy/index.html": ["privacy", () => <Privacy />],
  "terms/index.html": ["terms", () => <Terms />],
  "remote/index.html": ["web", () => <WebApp />],
};

export const pages = Object.keys(PAGES);

// `page` in `locale`: the body HTML and the translated `<head>` text. Await each before the next:
// `createI18n` sets the active locale that links read while rendering.
export async function render(page: string, locale: Locale) {
  const [key, element] = PAGES[page];
  const i18n = await createI18n(locale, page === "index.html" ? "/" : `/${page.replace(/index\.html$/, "")}`);
  const html = renderToString(<I18nextProvider i18n={i18n}>{element()}</I18nextProvider>);
  const meta = (field: keyof Messages["meta"]["home"]) => i18n.t(`meta.${key}.${field}`);
  return {
    html,
    head: { title: meta("title"), description: meta("description"), ogTitle: meta("ogTitle"), ogDescription: meta("ogDescription") },
  };
}
