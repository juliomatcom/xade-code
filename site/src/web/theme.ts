// The page follows the phone's light or dark setting ("system") until the user picks one in the menu;
// the choice stays in this browser.

export const THEMES = ["system", "light", "dark"] as const;
export type Theme = (typeof THEMES)[number];

const KEY = "xade-remote-theme";
/// The browser bar's color for each look.
const BAR = { dark: "#141313", light: "#e4e4e7" };

let current: Theme = "system";

const systemDark = () => globalThis.matchMedia?.("(prefers-color-scheme: dark)");

export function loadTheme(): Theme {
  if (typeof document === "undefined") return "system"; // Prerender.
  try {
    const kept = localStorage.getItem(KEY);
    return THEMES.find((t) => t === kept) ?? "system";
  } catch {
    return "system"; // Storage blocked.
  }
}

export function applyTheme(theme: Theme): void {
  current = theme;
  const look = theme !== "system" ? theme : systemDark()?.matches === false ? "light" : "dark";
  document.documentElement.dataset.theme = look;
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", BAR[look]);
  document.querySelector('meta[name="color-scheme"]')?.setAttribute("content", look);
}

export function saveTheme(theme: Theme): void {
  applyTheme(theme);
  try {
    localStorage.setItem(KEY, theme);
  } catch {
    // Storage blocked: the choice lasts until a reload.
  }
}

/// Applies the kept choice, and keeps "system" in step with the phone.
export function startTheme(): void {
  applyTheme(loadTheme());
  systemDark()?.addEventListener("change", () => applyTheme(current));
}
