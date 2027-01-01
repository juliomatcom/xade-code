import type { CSSProperties } from "react";
import { useT } from "./useT.ts";

// The agents Xade Code drives, with the landing's own marks.
const PROVIDERS = [
  { name: "Claude Code", icon: "/cli/claude-code.png" },
  { name: "Codex", icon: "/cli/openai.png" },
  { name: "Antigravity", icon: "/cli/antigravity.png" },
  { name: "OpenCode", icon: "/cli/opencode.png" },
  { name: "Grok", icon: "/cli/grok.png" },
  { name: "GitHub Copilot", icon: "/cli/copilot.png" },
  { name: "Local AI", icon: "/cli/local.svg" },
];

const CLI_ICONS: Record<string, string> = {
  claude: "/cli/claude-code.png",
  antigravity: "/cli/antigravity.png",
  codex: "/cli/openai.png",
  opencode: "/cli/opencode.png",
  grok: "/cli/grok.png",
  copilot: "/cli/copilot.png",
  local: "/cli/local.svg",
};

/** The provider's mark at `size` px. */
export function CliIcon({ provider, size = 16 }: { provider: string | null | undefined; size?: number }) {
  const src = provider ? CLI_ICONS[provider] : undefined;
  if (!src) return null;
  return <img className="cli-icon" src={src} alt="" aria-hidden="true" width={size} height={size} title={provider ?? undefined} />;
}

/** A row of every provider, breathing in turn as if each were waiting for you. */
export function Providers({ caption }: { caption?: string }) {
  const t = useT();
  return (
    <div className="providers">
      <ul aria-label={t("providers_aria")}>
        {PROVIDERS.map(({ name, icon }, i) => (
          <li key={name} title={name} style={{ "--i": i } as CSSProperties}>
            <img src={icon} alt={name} width={28} height={28} />
          </li>
        ))}
      </ul>
      <p className="muted small">{caption ?? t("providers_waiting")}</p>
    </div>
  );
}
