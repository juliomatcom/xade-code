import { useState } from "react";
import { CliIcon } from "./Providers.tsx";
import { useT } from "./useT.ts";
import type { Launchers } from "./types.ts";

/// `model` empty: the model, effort and Auto mode last used with that CLI.
export type Start = { kind: "single"; provider: string; model: string } | { kind: "multi"; team: string };

/// Starts a new session on the desktop: pick an open workspace, then a ready CLI or a saved team.
export function NewChat(props: {
  launchers: Launchers;
  workspace: string | null;
  onWorkspace(id: string): void;
  busy: boolean;
  error: string | null;
  onStart(workspace: string, what: Start): void;
}) {
  const t = useT();
  const { workspaces, providers, teams } = props.launchers;
  const [cli, setCli] = useState<string | null>(null);
  const [model, setModel] = useState("");
  const ws = workspaces.find((w) => w.id === props.workspace) ?? workspaces[0];
  const provider = providers.find((p) => p.id === cli) ?? providers[0];
  const models = provider?.models ?? [];
  // A model of a CLI that has since gone is never sent with another one.
  const selectedModel = models.some((m) => m.id === model) ? model : "";
  const pickCli = (id: string) => {
    setCli(id);
    setModel("");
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
      <section>
        <h2>{t("new_chat_session")}</h2>
        {providers.length === 0 ? (
          <p className="muted small">{t("new_chat_no_cli")}</p>
        ) : (
          <>
            <div className="cli-picks" role="radiogroup" aria-label={t("new_chat_session")}>
              {providers.map((p) => (
                <button
                  key={p.id}
                  role="radio"
                  aria-checked={p.id === provider?.id}
                  className={p.id === provider?.id ? "picked" : ""}
                  disabled={props.busy}
                  onClick={() => pickCli(p.id)}
                >
                  <CliIcon provider={p.id} size={18} />
                  <span>{p.name}</span>
                </button>
              ))}
            </div>
            {models.length > 0 && (
              <label className="field">
                <span>{t("new_chat_model")}</span>
                <select value={selectedModel} onChange={(e) => setModel(e.target.value)} disabled={props.busy}>
                  <option value="">{t("new_chat_last_model")}</option>
                  {models.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label || m.id}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <button className="primary" disabled={props.busy || !provider} onClick={() => provider && start({ kind: "single", provider: provider.id, model: selectedModel })}>
              {t("new_chat_start")}
            </button>
          </>
        )}
      </section>
      <section>
        <h2>{t("new_chat_team")}</h2>
        {teams.length === 0 ? (
          <p className="muted small">{t("new_chat_no_teams")}</p>
        ) : (
          <div className="launch-list">
            {teams.map((team) => (
              <button key={team.id} disabled={props.busy} onClick={() => start({ kind: "multi", team: team.id })}>
                <span className="row-icons">
                  {[...new Set(team.providers)].map((p) => (
                    <CliIcon key={p} provider={p} size={16} />
                  ))}
                </span>
                <span className="launch-main">
                  <span>{team.name}</span>
                  <span className="muted small">{team.handles.map((h) => `@${h}`).join(" · ")}</span>
                </span>
              </button>
            ))}
          </div>
        )}
      </section>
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
