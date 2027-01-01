import { StrictMode, type ReactNode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import { I18nextProvider } from "react-i18next";
import { startInstall } from "../web/install.ts";
import { createI18n, localeFromPath, localePath, savedLocale, stripLocale } from ".";

// Renders `app` into #root in the URL's locale. The build prerenders the page there, so it is
// hydrated; in `vite dev` #root is empty and it is rendered.
export async function mount(app: ReactNode): Promise<void> {
  startInstall(); // Before any await: the browser may offer at once.
  const urlLocale = localeFromPath(location.pathname);
  // If the user previously picked a non-English language and lands on an unprefixed URL,
  // redirect before hydrating. Crawlers have no saved preference, so SEO is unaffected.
  if (urlLocale === "en") {
    const preferred = savedLocale();
    if (preferred && preferred !== "en") {
      location.replace(localePath(location.pathname, preferred) + location.search + location.hash);
      return;
    }
  }
  const i18n = await createI18n(urlLocale, stripLocale(location.pathname));
  const root = document.getElementById("root")!;
  const tree = (
    <StrictMode>
      <I18nextProvider i18n={i18n}>{app}</I18nextProvider>
    </StrictMode>
  );
  if (root.hasChildNodes()) hydrateRoot(root, tree);
  else createRoot(root).render(tree);
}
