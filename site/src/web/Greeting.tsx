import { useT } from "./useT.ts";
import { CliIcon, cliName } from "./Providers.tsx";

// The roles the desktop names itself, in its stored English; any other was typed by the user.
const ROLES = {
  lead: "role_lead",
  planner: "role_planner",
  builder: "role_builder",
  reviewer: "role_reviewer",
  researcher: "role_researcher",
} as const;

/** An empty chat, as on the desktop: who is in it and that they are ready. */
export function Greeting({ members, team }: { members: { id: string; provider?: string; role?: string }[]; team: boolean }) {
  const t = useT();
  return (
    <div className="greeting">
      <ul>
        {members.map(({ id, provider, role }) => {
          const key = role?.toLowerCase();
          const builtIn = ROLES[key as keyof typeof ROLES];
          return (
            <li key={id} className={key === "lead" ? "lead" : undefined}>
              <CliIcon provider={provider} size={56} />
              {role && <span className="badge">{builtIn ? t(builtIn) : role}</span>}
            </li>
          );
        })}
      </ul>
      <p>{team ? t("greeting_team") : t("greeting", { name: cliName(members[0]?.provider) })}</p>
    </div>
  );
}
