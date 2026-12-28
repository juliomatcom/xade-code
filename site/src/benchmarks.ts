import type { TFunction } from "i18next";

// Every measured number on the site. Sizes are decimal MB except `installed` (MiB); memory is macOS
// physical footprint over all app processes, without the agent CLI; CPU is percent of one core.
export const measured = "December 26, 2026";

export const APPS = [
  { name: "Xade Code", version: "0.61.0", logo: "/compare/xade.png", color: "#10b981", releases: "https://github.com/juliomatcom/xade-code/releases" },
  { name: "T3 Code", version: "0.1.18", logo: "/compare/t3.png", color: "#d946ef", releases: "https://github.com/pingdotgg/t3code/releases" },
  { name: "Orca", version: "1.4.323", logo: "/compare/orca.png", color: "#3b82f6", releases: "https://github.com/stablyai/orca/releases" },
] as const;

// In the order of `APPS`; null where it was not measured.
export type Values = [xade: number, t3: number, orca: number | null];
export type Measure = { unit: "s" | "ms" | "MB" | "MiB" | "%"; digits: number; values: Values };

const measure = (unit: Measure["unit"], digits: number, ...values: Values): Measure => ({ unit, digits, values });

export const bench = {
  warmStart: measure("s", 2, 0.47, 1.15, 1.45),
  typingEmpty: measure("ms", 0, 22, 23, 24),
  typingLong: measure("ms", 0, 22, 26, null),
  scrollLong: measure("ms", 0, 35, 32, null),
  idleMemory: measure("MB", 0, 253, 548, 676),
  streamMemory: measure("MB", 0, 265, 956, 1118),
  turns12Memory: measure("MB", 0, 298, 745, 808),
  turns30Memory: measure("MB", 0, 297, 730, null),
  sessions1Memory: measure("MB", 0, 262, 635, 775),
  sessions3Memory: measure("MB", 0, 268, 618, 755),
  sessions5Memory: measure("MB", 0, 275, 632, 808),
  cliMemory: measure("MB", 0, 248, 219, 259),
  idleCpu: measure("%", 1, 0.8, 0.7, 1.7),
  streamCpu: measure("%", 0, 8, 21, 58),
  download: measure("MB", 0, 27, 248, 339),
  installed: measure("MiB", 0, 61, 589, 815),
} satisfies Record<string, Measure>;

export type MeasureKey = keyof typeof bench;

export const format = (m: Measure, value: number) => `${value.toFixed(m.digits)}${m.unit === "%" ? "" : " "}${m.unit}`;

// How many times Xade's number fits in another app's, to one decimal.
export const times = (key: MeasureKey, app: 1 | 2) => {
  const { values } = bench[key];
  const other = values[app];
  // Fails the build rather than printing "0.0×" for a number nobody measured.
  if (other === null) throw new Error(`times: ${key} was not measured for ${APPS[app].name}`);
  return (Math.round((other / values[0]) * 10) / 10).toFixed(1);
};

export type Chart = {
  tab: string;
  title: string;
  metrics: [label: string, key: MeasureKey][];
  footnote: string;
};

// The charts of the landing page, in the active language.
export function getCharts(t: TFunction): Chart[] {
  return [
    {
      tab: t("home.charts.memory.tab"),
      title: t("home.charts.memory.title", { times: times("idleMemory", 1) }),
      metrics: [
        [t("compare.metrics.idleMemory"), "idleMemory"],
        [t("compare.metrics.streamMemory"), "streamMemory"],
        [t("compare.metrics.streamCpu"), "streamCpu"],
      ],
      footnote: t("home.charts.memory.footnote", { measured }),
    },
    {
      tab: t("home.charts.size.tab"),
      title: t("home.charts.size.title", { times: times("download", 1) }),
      metrics: [
        [t("compare.metrics.download"), "download"],
        [t("compare.metrics.installed"), "installed"],
      ],
      footnote: t("home.charts.size.footnote", { measured }),
    },
  ];
}
