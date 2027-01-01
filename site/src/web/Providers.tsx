import type { CSSProperties } from "react";
import { useT } from "./useT.ts";

// The agents Xade Code drives, with the landing's own marks.
const PROVIDERS = [
  { id: "claude", name: "Claude Code", icon: "/cli/claude-code.png" },
  { id: "codex", name: "Codex", icon: "/cli/openai.png" },
  { id: "antigravity", name: "Antigravity", icon: "/cli/antigravity.png" },
  { id: "opencode", name: "OpenCode", icon: "/cli/opencode.png" },
  { id: "grok", name: "Grok", icon: "/cli/grok.png" },
  { id: "copilot", name: "GitHub Copilot", icon: "/cli/copilot.png" },
  { id: "local", name: "Local AI", icon: "/cli/local.svg" },
];

const known = (id: string | null | undefined) => PROVIDERS.find((p) => p.id === id);

/** The CLI's name; the app's own when an older desktop did not say which CLI it is. */
export const cliName = (id: string | null | undefined) => known(id)?.name ?? "Xade Code";

/** The provider's mark at `size` px. */
export function CliIcon({ provider, size = 16 }: { provider: string | null | undefined; size?: number }) {
  const src = known(provider)?.icon;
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
