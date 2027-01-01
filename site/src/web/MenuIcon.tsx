// The page menu's line icons, drawn inline so they show at once.

const PATHS = {
  home: "M4 11.5 12 4l8 7.5M6 10v10h12V10",
  install: "M12 4v11M7.5 10.5 12 15l4.5-4.5M5 20h14",
  close: "M6 6l12 12M18 6 6 18",
  disconnect: "M10 4H5v16h5M14 8l4 4-4 4M18 12H9",
  system: "M3 5h18v11H3zM9 20h6M12 16v4",
  light: "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5 19 19M19 5l-1.5 1.5M6.5 17.5 5 19",
  dark: "M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5",
};

export function MenuIcon({ name }: { name: keyof typeof PATHS }) {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}
