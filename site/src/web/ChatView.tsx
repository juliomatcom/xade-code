import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { CodeBlock, Markdown } from "./Markdown.tsx";
import { rich, useT } from "./useT.ts";
import { Dot } from "./Sidebar.tsx";
import { CliIcon } from "./Providers.tsx";
import { WorkingLines } from "./WorkingLines.tsx";
import { working } from "./working.ts";
import {
  buildTeamFeed,
  composeTeamText,
  effectiveTarget,
  handleCompletions,
  hasTeamBody,
  liveMembers,
  stripTarget,
} from "./team.ts";
import { MAX_UPLOAD } from "./upload.ts";
import { olderCursors } from "./store.ts";
import { MicButton, RetryButton, useVoice, VoicePanel } from "./Voice.tsx";
import type { VoiceApi } from "./Voice.tsx";
import { appendTranscript } from "./voice.ts";
import { placeCards, placeTeamCards, teamCardMessageIds } from "./cards.ts";
import { TurnCard } from "./Card.tsx";
import { ImageLayoutCtx, RemoteImage } from "./Image.tsx";
import { toolGroup, toolRuns, toolStatus } from "./tools.ts";
import type { Opened, Thread } from "./store.ts";
import type { ClientMsg, OlderCursor, RemoteCard, RemoteMessage, RemotePermission, RemoteSessionSummary } from "./types.ts";

/// Chosen target pills by session, kept only in memory so they survive in-page remounts, not reloads.
const stickyTargets = new Map<string, string>();

function ToolCard({ call, result }: { call: RemoteMessage; result?: RemoteMessage }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <div className={`tool${result?.is_error ? " tool-error" : ""}`}>
      <button className="tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className="chev">{open ? "▾" : "▸"}</span>
        <span className="tool-name">{call.tool_name ?? t("tool")}</span>
        <span className="muted small">{t(`tool_${toolStatus(result)}`)}</span>
      </button>
      {open && (
        <div className="tool-body">
          {call.tool_payload && <CodeBlock lang="json" text={call.tool_payload} />}
          {result?.text && <CodeBlock lang="" text={result.text} />}
        </div>
      )}
    </div>
  );
}

/// Consecutive tool calls as one row that opens into their cards; failures show while closed.
function ToolGroup({ calls, results }: { calls: RemoteMessage[]; results: Map<string, RemoteMessage> }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const info = toolGroup(calls, results);
  return (
    <div className={`tool${info.failed > 0 ? " tool-error" : ""}`}>
      <button className="tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className="chev">{open ? "▾" : "▸"}</span>
        <span className="tool-name">
          {t("tool_group_count", { n: info.total })} <span className="muted">· {info.names}</span>
          {info.failed > 0 && <span className="tool-failed"> · {t("tool_group_failed", { n: info.failed })}</span>}
        </span>
        <span className="muted small">{t(`tool_${info.status}`)}</span>
      </button>
      {open && (
        <div className="tool-group-body">
          {calls.map((c) => (
            <ToolCard key={c.id} call={c} result={c.tool_use_id ? results.get(c.tool_use_id) : undefined} />
          ))}
        </div>
      )}
    </div>
  );
}

function cardsAfter(
  list: RemoteCard[] | undefined,
  staleBefore: number | null | undefined,
  filesBefore: number | null | undefined,
) {
  return (
    list?.map((card) => (
      <TurnCard key={card.prompt_id} card={card} staleBefore={staleBefore} filesBefore={filesBefore} />
    )) ?? null
  );
}

function Transcript({
  thread,
  sessionId,
  showSender,
  provider,
  staleBefore,
  filesBefore,
}: {
  thread: Thread;
  sessionId: string;
  showSender: boolean;
  provider?: string | null;
  staleBefore?: number | null;
  filesBefore?: number | null;
}) {
  const t = useT();
  const placed = useMemo(() => placeCards(thread.messages, Object.values(thread.cards ?? {})), [thread.messages, thread.cards]);
  const results = useMemo(() => {
    const map = new Map<string, RemoteMessage>();
    for (const m of thread.messages) if (m.role === "tool_result" && m.tool_use_id) map.set(m.tool_use_id, m);
    return map;
  }, [thread.messages]);
  const pairedResults = useMemo(
    () =>
      new Set(
        thread.messages
          .filter((m) => m.role === "tool_result" && m.tool_use_id && thread.messages.some((c) => c.role === "tool_call" && c.tool_use_id === m.tool_use_id))
          .map((m) => m.id),
      ),
    [thread.messages],
  );
  const runEnd = useMemo(() => new Map(toolRuns(thread.messages)), [thread.messages]);
  let insideRun = -1;
  const line = working(thread);
  return (
    <>
      {cardsAfter(placed.after.get(-1), staleBefore, filesBefore)}
      {thread.messages.map((m, i) => {
        if (i <= insideRun) return <Fragment key={m.id}>{cardsAfter(placed.after.get(i), staleBefore, filesBefore)}</Fragment>;
        const end = runEnd.get(i);
        if (end !== undefined) {
          insideRun = end;
          const calls = thread.messages.slice(i, end + 1).filter((c) => c.role === "tool_call");
          return (
            <Fragment key={m.id}>
              <ToolGroup calls={calls} results={results} />
              {cardsAfter(placed.after.get(i), staleBefore, filesBefore)}
            </Fragment>
          );
        }
        const result = m.tool_use_id ? results.get(m.tool_use_id) : undefined;
        let node: ReactNode = null;
        if (m.role === "tool_call") {
          node = <ToolCard call={m} result={result} />;
        } else if (m.role === "tool_result") {
          if (!pairedResults.has(m.id)) node = <ToolCard call={{ ...m, tool_name: "result" }} />;
        } else {
          const text = m.role === "assistant" && placed.withCard.has(i) && m.body != null ? m.body : m.text;
          node = (
            <div className={`msg ${m.role}`}>
              {showSender && m.sender_handle && <div className="sender">@{m.sender_handle}</div>}
              {m.role === "assistant" ? (
                <Markdown text={text} />
              ) : (
                <>
                  <p className="plain">{text}</p>
                  {m.role === "user" && m.images && m.images.length > 0 && (
                    <div className="msg-images">
                      {m.images.map((id) => (
                        <RemoteImage key={id} id={id} alt={t("image_attached")} />
                      ))}
                    </div>
                  )}
                </>
              )}
            </div>
          );
        }
        return (
          <Fragment key={m.id}>
            {node}
            {cardsAfter(placed.after.get(i), staleBefore, filesBefore)}
          </Fragment>
        );
      })}
      {thread.liveText && (
        <div className="msg assistant">
          <Markdown text={thread.liveText} />
        </div>
      )}
      <WorkingLines key={sessionId} lines={line ? [{ ...line, id: sessionId, provider }] : []} />
    </>
  );
}

function PermissionBanner({ p, send, handle }: { p: RemotePermission; send(m: ClientMsg): void; handle?: string }) {
  const t = useT();
  const answer = (allow: boolean, enable_auto: boolean) =>
    send({ type: "respond_permission", session_id: p.session_id, request_id: p.request_id, allow, enable_auto });
  return (
    <div className="perm">
      <div>
        {handle && <div className="sender">@{handle}</div>}
        {rich(t("wants_permission", { tool: p.tool_name }))}
        <div className="muted small perm-sum">{p.summary}</div>
      </div>
      <div className="perm-actions">
        <button className="primary" onClick={() => answer(true, false)}>{t("approve")}</button>
        <button onClick={() => answer(true, true)}>{t("approve_auto")}</button>
        <button className="danger" onClick={() => answer(false, false)}>{t("deny")}</button>
      </div>
    </div>
  );
}

export function ChatView(props: {
  summary: RemoteSessionSummary | undefined;
  opened: Opened;
  /** The desktop's protocol version from its `hello`. */
  protocol: number;
  send(m: ClientMsg): void;
  /** Sends a file to the desktop and resolves with its `#path` mention; absent on older desktops. */
  attach?: (file: File) => Promise<string>;
  /** Closes the session on the desktop, its window included; absent on older desktops. */
  close?: () => void;
  /** Pages back the threads named; absent on desktops that send whole transcripts. */
  loadOlder?: (cursors: OlderCursor[]) => void;
  /** Voice input; absent when the desktop is older than protocol 4 or never said it has voice. */
  voice?: VoiceApi;
}) {
  const t = useT();
  const { opened, summary, send } = props;
  const isMulti = opened.kind === "multi";
  const memberIds = Object.keys(opened.members);
  const [tab, setTab] = useState<string>("team");
  const activeTab = isMulti && tab !== "team" && opened.members[tab] ? tab : "team";
  const thread = isMulti && activeTab !== "team" ? opened.members[activeTab].thread : opened.thread;
  // The thread is live; the list only refreshes in batches.
  const status = !isMulti || activeTab !== "team" ? thread.status : (summary?.status ?? thread.status);
  const running = status === "streaming" || status === "starting";
  const perms = isMulti ? memberIds.flatMap((id) => opened.members[id].thread.permissions) : opened.thread.permissions;
  const memberAlert = memberIds.some((id) => opened.members[id].thread.status === "needs_approval" || opened.members[id].thread.permissions.length > 0);

  const providerOf = (sessionId: string) => summary?.members.find((m) => m.session_id === sessionId)?.provider;
  const feed = useMemo(() => (isMulti ? placeTeamCards(opened, buildTeamFeed(opened)) : []), [isMulti, opened]);
  const teamCardIds = useMemo(() => (isMulti ? teamCardMessageIds(opened) : new Set<string>()), [isMulti, opened]);
  const live = isMulti ? liveMembers(opened) : [];

  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  // Where the view was when older messages were asked for: once they are in, it stays on the
  // same message instead of jumping.
  const anchor = useRef<{ height: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    if (anchor.current && !opened.loadingOlder) {
      el.scrollTop = anchor.current.top + (el.scrollHeight - anchor.current.height);
      anchor.current = null;
    } else if (stick.current) el.scrollTop = el.scrollHeight;
  });
  const older = props.loadOlder ? olderCursors(opened, isMulti ? activeTab : null) : [];
  const pageBack = () => {
    const el = scroller.current;
    if (!el || !props.loadOlder || opened.loadingOlder || older.length === 0) return;
    anchor.current = { height: el.scrollHeight, top: el.scrollTop };
    props.loadOlder(older);
  };
  // A page too short to scroll can never reach the top by scrolling: fill the screen first, never
  // asking twice from the same cursors.
  const autoAsked = useRef("");
  useEffect(() => {
    const el = scroller.current;
    if (!el || opened.loadingOlder || older.length === 0 || el.scrollHeight > el.clientHeight + 8) return;
    const key = JSON.stringify(older);
    if (autoAsked.current === key) return;
    autoAsked.current = key;
    pageBack();
  });
  useEffect(() => {
    stick.current = true;
    // An answer for the tab left behind must not move this one.
    anchor.current = null;
  }, [opened.id, activeTab]);

  const statusLabel = t(`st_${status}`);
  const showAuto = props.protocol >= 8 && status !== "closed" && (!isMulti || activeTab !== "team");

  const [text, setText] = useState("");
  // The target pill chosen in a multi-session: null is All, per session, in memory only.
  const [stickyState, setStickyState] = useState<{ id: string; handle: string | null }>(() => ({
    id: opened.id,
    handle: stickyTargets.get(opened.id) ?? null,
  }));
  const stickyTarget = stickyState.id === opened.id ? stickyState.handle : (stickyTargets.get(opened.id) ?? null);
  const area = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
  }, [text]);

  // `@` at the start of a team message offers the members' handles, as on the desktop.
  const handles = memberIds.map((id) => opened.members[id].handle);
  const completions = isMulti ? handleCompletions(text, handles) : [];
  const selectedTarget = isMulti ? effectiveTarget(text, handles, stickyTarget) : null;
  const pickTarget = (handle: string | null) => {
    if (handle === null) stickyTargets.delete(opened.id);
    else stickyTargets.set(opened.id, handle);
    setStickyState({ id: opened.id, handle });
    setText((prev) => stripTarget(prev, handles));
    area.current?.focus();
  };
  // Keep the active target pill visible without scrolling the page.
  const pills = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const wrap = pills.current;
    if (!wrap) return;
    const active = wrap.querySelector<HTMLElement>(".target-pill.on");
    if (!active) return;
    const wrapRect = wrap.getBoundingClientRect();
    const activeRect = active.getBoundingClientRect();
    if (activeRect.left < wrapRect.left) wrap.scrollLeft -= wrapRect.left - activeRect.left;
    else if (activeRect.right > wrapRect.right) wrap.scrollLeft += activeRect.right - wrapRect.right;
  }, [opened.id, selectedTarget]);

  // A transcript lands in the input, then the input gets the focus (it is not on screen while recording).
  const [focusInput, setFocusInput] = useState(0);
  const voice = useVoice(props.voice, opened.id, (spoken) => {
    setText((prev) => appendTranscript(prev, spoken));
    setFocusInput((n) => n + 1);
  });
  useEffect(() => {
    if (focusInput > 0) area.current?.focus();
  }, [focusInput]);

  const [note, setNote] = useState<string | null>(null);
  const [attaching, setAttaching] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const attachFiles = async (files: File[]) => {
    if (!props.attach) return;
    setAttaching(true);
    let failed: string | null = null;
    for (const f of files) {
      if (f.size > MAX_UPLOAD) {
        failed = t("attach_too_big", { name: f.name, mb: MAX_UPLOAD / (1024 * 1024) });
        continue;
      }
      setNote(t("attaching", { name: f.name }));
      try {
        const mention = await props.attach(f);
        setText((prev) => `${prev}${prev && !/\s$/.test(prev) ? " " : ""}${mention} `);
      } catch (e) {
        failed = t("attach_failed", { name: f.name, error: (e as Error).message });
      }
    }
    setNote(failed);
    setAttaching(false);
  };

  const submit = () => {
    const t = text.trim();
    if (!t) return;
    setNote(null);
    voice.forget();
    const message = isMulti ? composeTeamText(text, handles, stickyTarget, props.protocol) : t;
    send({ type: "send", id: opened.id, kind: opened.kind, text: message, steer: !isMulti && running });
    setText("");
    stick.current = true;
  };

  const onImageResize = useCallback((el: HTMLElement, delta: number) => {
    const scrollerEl = scroller.current;
    if (!scrollerEl || stick.current) return;
    if (el.getBoundingClientRect().top < scrollerEl.getBoundingClientRect().top) {
      scrollerEl.scrollTop += delta;
    }
  }, []);

  return (
    <ImageLayoutCtx.Provider value={onImageResize}>
      <section className="chat">
      <header className={`chat-head${showAuto ? " has-auto-pill" : ""}`}>
        <div className="chat-title">
          <b>{summary?.title || t("session")}</b>
          <span className="muted small">{summary?.workspace}</span>
        </div>
        <span className="badge status" title={statusLabel}>
          <Dot status={status} /> <span className="status-text">{statusLabel}</span>
        </span>
        {showAuto && (
          <button
            type="button"
            className={`auto-pill${thread.autoMode ? " on" : ""}`}
            aria-pressed={thread.autoMode}
            aria-label={t("auto_aria")}
            title={t("auto_aria")}
            onClick={() =>
              send({
                type: "set_auto_mode",
                session_id: isMulti ? activeTab : opened.id,
                on: !thread.autoMode,
              })
            }
          >
            {t("auto")}
          </button>
        )}
        {props.close && (
          <button
            className="icon chat-close"
            aria-label={t("close_session")}
            title={t("close_session")}
            onClick={() => {
              // Always ask: a tap near the header must not close the session. A running turn stops with it.
              const running = status === "streaming" || status === "starting";
              if (!window.confirm(t(running ? "close_running" : "close_confirm"))) return;
              props.close?.();
            }}
          >
            <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        )}
      </header>

      {isMulti && (
        <nav className="tabs">
          <button className={activeTab === "team" ? "tab on" : "tab"} onClick={() => setTab("team")}>
            {t("team")} {memberAlert && <span className="badge warn-badge">!</span>}
          </button>
          {memberIds.map((id) => (
            <button key={id} className={activeTab === id ? "tab on" : "tab"} onClick={() => setTab(id)}>
              <Dot status={opened.members[id].thread.status} /> @{opened.members[id].handle}
            </button>
          ))}
        </nav>
      )}

      {opened.paused !== null && (
        <div className="banner">
          <span>{t("paused_after", { n: opened.paused })}</span>
          <button onClick={() => send({ type: "resume_broadcasts", multi_id: opened.id })}>{t("resume_broadcasts")}</button>
        </div>
      )}
      {opened.error && <div className="banner error-banner">{opened.error}</div>}

      <div
        className="transcript"
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
          if (el.scrollTop < 200) pageBack();
        }}
      >
        {opened.loadingOlder && (
          <div className="older-loading small" role="status">
            <span className="spinner small-spinner" aria-hidden="true" /> {t("loading_older")}
          </div>
        )}
        {isMulti && activeTab === "team" ? (
          <>
            {feed.map((m, i) => {
              if (m.kind === "user") {
                return (
                  <div key={m.id} className="msg user">
                    <div className="sender">
                      {t("you")}
                      {m.targets.length > 0 && <span className="muted"> → {m.targets.map((x) => `@${x}`).join(", ")}</span>}
                    </div>
                    <p className="plain">{m.text}</p>
                  </div>
                );
              }
              if (m.kind === "broadcast") {
                return (
                  <div key={m.id} className="msg broadcast">
                    <div className="sender">
                      @{m.handle}
                      {m.targets.length > 0 && <span className="muted"> → {m.targets.map((x) => `@${x}`).join(" ")}</span>}
                    </div>
                    <Markdown text={m.text} />
                  </div>
                );
              }
              if (m.kind === "card") {
                const prev = i > 0 ? feed[i - 1] : null;
                const direct = prev?.kind === "member" && prev.sessionId === m.sessionId;
                return (
                  <div key={m.id} className="feed-card">
                    {!direct && (
                      <div className="sender">
                        <CliIcon provider={providerOf(m.sessionId)} size={14} /> @{m.handle}
                      </div>
                    )}
                    <TurnCard
                      card={m.card}
                      staleBefore={opened.staleBefore ?? null}
                      filesBefore={opened.filesBefore ?? null}
                    />
                  </div>
                );
              }
              const text = m.body != null && teamCardIds.has(m.id) ? m.body : m.text;
              return (
                <div key={m.id} className="msg assistant">
                  <div className="sender">
                    <CliIcon provider={providerOf(m.sessionId)} size={14} /> @{m.handle}
                  </div>
                  <Markdown text={text} />
                </div>
              );
            })}
            {live.map((m) => (
              <div key={m.sessionId} className="msg assistant">
                <div className="sender">
                  <CliIcon provider={providerOf(m.sessionId)} size={14} /> @{m.handle}
                </div>
                <Markdown text={m.text} />
              </div>
            ))}
            <WorkingLines
              linger
              lines={memberIds.flatMap((id) => {
                const line = working(opened.members[id].thread);
                return line ? [{ ...line, id, provider: providerOf(id), handle: opened.members[id].handle }] : [];
              })}
            />
          </>
        ) : (
          <Transcript
            thread={thread}
            sessionId={isMulti ? activeTab : opened.id}
            showSender={false}
            provider={isMulti ? providerOf(activeTab) : summary?.provider}
            staleBefore={opened.staleBefore ?? null}
            filesBefore={opened.filesBefore ?? null}
          />
        )}
      </div>

      {perms.map((p) => (
        <PermissionBanner
          key={p.request_id}
          p={p}
          send={send}
          handle={isMulti ? opened.members[p.session_id]?.handle : undefined}
        />
      ))}

      <div className="composer-wrap">
        {completions.length > 0 && (
          <div className="handle-pop" role="listbox">
            {completions.map((h) => (
              <button key={h} type="button" role="option" aria-selected={false} onClick={() => pickTarget(h)}>
                @{h}
              </button>
            ))}
          </div>
        )}
        {note && <p className="muted small attach-note">{note}</p>}
        {voice.notice && (
          <p className="muted small attach-note" role="status">
            {voice.notice}
          </p>
        )}
        {isMulti && (
          <div className="target-pills" ref={pills}>
            <button
              type="button"
              className={`target-pill${selectedTarget === null ? " on" : ""}`}
              aria-pressed={selectedTarget === null}
              onClick={() => pickTarget(null)}
            >
              {t("target_all")}
            </button>
            {memberIds.map((id) => {
              const handle = opened.members[id].handle;
              const on = selectedTarget?.toLowerCase() === handle.toLowerCase();
              return (
                <button
                  key={id}
                  type="button"
                  className={`target-pill${on ? " on" : ""}`}
                  aria-pressed={on}
                  onClick={() => pickTarget(handle)}
                >
                  @{handle}
                </button>
              );
            })}
          </div>
        )}
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          {props.attach && (
            <>
              <button
                type="button"
                className="attach"
                aria-label={t("attach")}
                title={t("attach")}
                disabled={attaching || voice.busy}
                onClick={() => fileInput.current?.click()}
              >
                <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M21 11.5 12.6 19.9a5.5 5.5 0 0 1-7.8-7.8l8.5-8.5a3.7 3.7 0 0 1 5.2 5.2l-8.5 8.5a1.8 1.8 0 0 1-2.6-2.6l7.8-7.8" />
                </svg>
              </button>
              <input
                ref={fileInput}
                type="file"
                multiple
                hidden
                onChange={(e) => {
                  const files = Array.from(e.currentTarget.files ?? []);
                  e.currentTarget.value = "";
                  void attachFiles(files);
                }}
              />
            </>
          )}
          {voice.busy ? (
            <VoicePanel v={voice} />
          ) : (
            <textarea
              ref={area}
              rows={1}
              value={text}
              placeholder={isMulti ? t("placeholder_team") : t("placeholder")}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (completions.length > 0 && (e.key === "Tab" || e.key === "Enter") && !e.shiftKey) {
                  e.preventDefault();
                  pickTarget(completions[0]);
                  return;
                }
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && matchMedia("(hover: hover)").matches) {
                  e.preventDefault();
                  submit();
                }
              }}
            />
          )}
          {/* The mic stays whenever voice works, also during a turn and with a draft (speech is appended). */}
          {!voice.busy && props.voice && voice.hasBuffer && <RetryButton onClick={voice.retry} />}
          {!voice.busy && props.voice && <MicButton onClick={voice.begin} />}
          {/* Send appears only once there is something to send. */}
          {!voice.busy && (isMulti ? hasTeamBody(text, handles) : text.trim().length > 0) && (
            <button type="submit" className="primary send" aria-label={t("send")} title={t("send")}>
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M12 19V5M5 12l7-7 7 7" />
              </svg>
            </button>
          )}
          {/* Stop always sits rightmost, as on the desktop. */}
          {running && !voice.busy && (
            <button type="button" className="stop" aria-label={t("stop")} title={t("stop")} onClick={() => send({ type: "interrupt", id: opened.id, kind: opened.kind })}>
              <svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true">
                <rect x="5" y="5" width="14" height="14" fill="currentColor" />
              </svg>
            </button>
          )}
        </form>
      </div>
      </section>
    </ImageLayoutCtx.Provider>
  );
}
