import { useState } from "react";
import { CliIcon } from "./Providers.tsx";
import { useT } from "./useT.ts";
import { soloChoice } from "./solo.ts";
import type { Effort, Launchers } from "./types.ts";

/// `model` empty: the model, effort and Auto mode last used with that CLI.
export type Start = { kind: "single"; provider: string; model: string; effort: Effort } | { kind: "multi"; team: string };

const handles = (names: string[]) => names.map((h) => `@${h}`).join(" · ");

function TeamIcons({ providers, size }: { providers: string[]; size: number }) {
  return (
    <span className="row-icons">
      {[...new Set(providers)].map((p) => (
        <CliIcon key={p} provider={p} size={size} />
      ))}
    </span>
  );
}

/// Starts a new session on the desktop: pick an open workspace, then start its team or a solo
/// session with one tap each, or choose another team, CLI or model below.
export function NewChat(props: {
  launchers: Launchers;
  workspace: string | null;
  onWorkspace(id: string): void;
  busy: boolean;
  error: string | null;
  onStart(workspace: string, what: Start): void;
}) {
  const t = useT();
  const { workspaces, providers, teams, next_provider } = props.launchers;
  const [cli, setCli] = useState<string | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const [effort, setEffort] = useState<Effort | null>(null);
  const ws = workspaces.find((w) => w.id === props.workspace) ?? workspaces[0];
  const team = teams.find((x) => x.id === ws?.next_team) ?? teams[0];
  const otherTeams = teams.filter((x) => x !== team);
  const solo = providers.find((p) => p.id === next_provider) ?? providers[0];
  const provider = providers.find((p) => p.id === cli) ?? solo;
  const models = provider?.models ?? [];
  const next = soloChoice(solo, null, null);
  const chosen = soloChoice(provider, model, effort);
  const level = (e: Effort) => t(`new_chat_effort_${e}`);
  const pickCli = (id: string) => {
    setCli(id);
    setModel(null);
    setEffort(null);
  };
  if (!ws) {
    return (
      <div className="card plain">
        <p className="muted">{t("new_chat_no_workspace")}</p>
      </div>
    );
  }
  const start = (what: Start) => {
    if (!props.busy) props.onStart(ws.id, what);
  };
  return (
    <div className="card new-chat">
      <h1>{t("new_chat")}</h1>
      <label className="field">
        <span>{t("new_chat_workspace")}</span>
        <select value={ws.id} onChange={(e) => props.onWorkspace(e.target.value)} disabled={props.busy}>
          {workspaces.map((w) => (
            <option key={w.id} value={w.id}>
              {w.name}
            </option>
          ))}
        </select>
      </label>
      <div className="quick-starts">
        {solo && (
          <button className="quick-start" disabled={props.busy} onClick={() => start({ kind: "single", provider: solo.id, model: next.model, effort: next.effort })}>
            <span className="quick-kind">{t("new_chat_session")}</span>
            <TeamIcons providers={[solo.id]} size={18} />
            <span className="quick-name" title={next.label || solo.name}>
              {next.label || solo.name}
            </span>
            <span className="muted small">
              {next.model ? [solo.name, ...(next.efforts.length ? [level(next.effort)] : [])].join(" · ") : t("new_chat_last_used")}
            </span>
          </button>
        )}
        {team && (
          <button className="quick-start" disabled={props.busy} onClick={() => start({ kind: "multi", team: team.id })}>
            <span className="quick-kind">{t("new_chat_team")}</span>
            <TeamIcons providers={team.providers} size={18} />
            <span className="quick-name" title={team.name}>{team.name}</span>
            <span className="muted small">{handles(team.handles)}</span>
          </button>
        )}
      </div>
      {teams.length === 0 && <p className="muted small">{t("new_chat_no_teams")}</p>}
      {providers.length === 0 && <p className="muted small">{t("new_chat_no_cli")}</p>}
      {otherTeams.length > 0 && (
        <section>
          <h2>{t("new_chat_other_teams")}</h2>
          <div className="launch-list">
            {otherTeams.map((x) => (
              <button key={x.id} disabled={props.busy} onClick={() => start({ kind: "multi", team: x.id })}>
                <TeamIcons providers={x.providers} size={16} />
                <span className="launch-main">
                  <span title={x.name}>{x.name}</span>
                  <span className="muted small">{handles(x.handles)}</span>
                </span>
              </button>
            ))}
          </div>
        </section>
      )}
      {provider && (providers.length > 1 || models.length > 0) && (
        <section>
          <h2>{t("new_chat_choose")}</h2>
          {providers.length > 1 && (
            <div className="cli-picks" role="radiogroup" aria-label={t("new_chat_choose")}>
              {providers.map((p) => (
                <button
                  key={p.id}
                  role="radio"
                  aria-checked={p.id === provider.id}
                  className={p.id === provider.id ? "picked" : ""}
                  disabled={props.busy}
                  onClick={() => pickCli(p.id)}
                >
                  <CliIcon provider={p.id} size={18} />
                  <span>{p.name}</span>
                </button>
              ))}
            </div>
          )}
          {models.length > 0 && (
            <label className="field">
              <span>{t("new_chat_model")}</span>
              <select value={chosen.model} onChange={(e) => setModel(e.target.value)} disabled={props.busy}>
                {!chosen.model && <option value="">{t("new_chat_last_model")}</option>}
                {models.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.label || m.id}
                  </option>
                ))}
              </select>
            </label>
          )}
          {chosen.efforts.length > 0 && (
            <label className="field">
              <span>
                {t("new_chat_thinking")}: <b className={`effort-name ${chosen.effort}`}>{level(chosen.effort)}</b>
              </span>
              <input
                type="range"
                className={`effort ${chosen.effort}`}
                min={0}
                max={chosen.efforts.length - 1}
                value={chosen.efforts.indexOf(chosen.effort)}
                aria-valuetext={level(chosen.effort)}
                onChange={(e) => setEffort(chosen.efforts[Number(e.target.value)])}
                disabled={props.busy}
              />
            </label>
          )}
          <button disabled={props.busy} onClick={() => start({ kind: "single", provider: provider.id, model: chosen.model, effort: chosen.effort })}>
            {t("new_chat_start")}
          </button>
        </section>
      )}
      {props.busy && (
        <p className="muted launch-status">
          <span className="spinner small-spinner" role="status" aria-hidden="true" /> {t("new_chat_starting")}
        </p>
      )}
      {props.error && <p className="alert">{t("new_chat_failed", { error: props.error })}</p>}
    </div>
  );
}

/// The desktop's note-pencil: start a new chat.
export function NewChatIcon({ size = 20 }: { size?: number }) {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 4H5.5A1.5 1.5 0 0 0 4 5.5v13A1.5 1.5 0 0 0 5.5 20h13a1.5 1.5 0 0 0 1.5-1.5V12" />
      <path d="M17.5 3.5l3 3L12 15H9v-3z" />
    </svg>
  );
}
