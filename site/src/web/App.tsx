import { useCallback, useEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore } from "react";
import { ChatView } from "./ChatView.tsx";
import { ImageProvider } from "./Image.tsx";
import { ImageLoader, canLoadImages } from "./images.ts";
import { unpackOffer } from "./codec.ts";
import type { Offer } from "./codec.ts";
import { href } from "../i18n";
import { useT } from "./useT.ts";
import { Providers } from "./Providers.tsx";
import { ChatsIcon, Pairing, Reconnect, Welcome } from "./ConnectView.tsx";
import type { Phase, RelayState } from "./ConnectView.tsx";
import { ReconnectLoop } from "./reconnect.ts";
import type { ReconnectSnapshot } from "./reconnect.ts";
import { addHostAddrs, inspectReconnectStats, Link, prepare } from "./rtc.ts";
import type { IceCreds, Prepared } from "./rtc.ts";
import { NewChat, NewChatIcon } from "./NewChat.tsx";
import type { Start } from "./NewChat.tsx";
import { Sidebar } from "./Sidebar.tsx";
import { WaveGrid } from "./WaveGrid.tsx";
import { AutoButton } from "./AutoButton.tsx";
import { MenuIcon } from "./MenuIcon.tsx";
import { InstallBanner } from "./InstallBanner.tsx";
import { install, installOffer, onInstallOffer } from "./install.ts";
import { loadTheme, saveTheme, THEMES } from "./theme.ts";
import { addPending, initialState, reduce, stillThere } from "./store.ts";
import { Uploads } from "./upload.ts";
import { VoiceJobs, voiceMode } from "./voice.ts";
import { hearHostAddrs, postAnswer, postAnswerRetrying, tokenFromHex } from "./worker.ts";
import { versionGap } from "./version.ts";
import type { State } from "./store.ts";
import type { ClientMsg, HostMsg, OlderCursor, SessionKind } from "./types.ts";

declare const __XADE_VERSION__: string;
/// The Xade Code version this page was built with; the desktop should run the same one.
const PAGE_VERSION = __XADE_VERSION__;

const SAVED_KEY = "xade_remote_session";
/// How long New chat waits for the desktop's answer (the desktop itself gives up after 20 s).
const CREATE_WAIT_MS = 30_000;
/// A session being opened that sends nothing for this long did not open.
const OPEN_STALL_MS = 15_000;

interface SavedSession {
  packedOffer: string;
  reconnectToken: string;
  iceUfrag?: string;
  icePwd?: string;
  lastSession?: { id: string; kind: SessionKind };
}

/// The session of this tab, for browsers that cannot keep the certificate or the storage: a
/// network switch must still reconnect, even if a closed tab cannot.
let tabSession: SavedSession | null = null;

function loadSaved(): SavedSession | null {
  return loadStored() ?? tabSession;
}

function loadStored(): SavedSession | null {
  try {
    const raw = localStorage.getItem(SAVED_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<SavedSession>;
    if (typeof parsed.packedOffer !== "string" || typeof parsed.reconnectToken !== "string") return null;
    return {
      packedOffer: parsed.packedOffer,
      reconnectToken: parsed.reconnectToken,
      iceUfrag: typeof parsed.iceUfrag === "string" ? parsed.iceUfrag : undefined,
      icePwd: typeof parsed.icePwd === "string" ? parsed.icePwd : undefined,
      lastSession: parsed.lastSession,
    };
  } catch {
    return null;
  }
}

/** Keeps `s` for this tab, and for a reopened one when the certificate outlives it (`persist`). */
function saveSession(s: SavedSession, persist: boolean): void {
  tabSession = s;
  if (!persist) return;
  try {
    localStorage.setItem(SAVED_KEY, JSON.stringify(s));
  } catch {
    // Private browsing or full storage: reconnect still works until tab reload.
  }
}

function clearSaved(): void {
  tabSession = null;
  try {
    localStorage.removeItem(SAVED_KEY);
  } catch {
    // Ignore storage errors.
  }
}

function readOffer(): { packed: string; offer: Offer } | null | "none" {
  const h = location.hash.replace(/^#/, "");
  if (!h) return "none";
  try {
    return { packed: h, offer: unpackOffer(h) };
  } catch {
    return null;
  }
}

export default function App() {
  const [phase, setPhase] = useState<Phase>("instructions");
  const [prepared, setPrepared] = useState<Prepared | null>(null);
  // Whether the answer reached the offer's worker; null when the offer names none.
  const [relay, setRelay] = useState<RelayState | null>(null);
  // The live link went quiet or the phone went offline: shown as "Reconnecting" until traffic is back.
  const [linkStale, setLinkStale] = useState(false);
  const [state, dispatch] = useReducer(
    (s: State, a: HostMsg | { type: "clear_notice" } | { type: "clear_opened" } | { type: "loading_older" } | { type: "sent"; id: string; text: string }): State =>
      a.type === "clear_notice"
        ? { ...s, notice: null }
        : a.type === "clear_opened"
          ? { ...s, opened: null }
          : a.type === "loading_older"
            ? { ...s, opened: s.opened && { ...s.opened, loadingOlder: true } }
            : a.type === "sent"
              ? { ...s, opened: s.opened?.id === a.id ? addPending(s.opened, a.text) : s.opened }
              : reduce(s, a),
    initialState as State,
  );
  const [menu, setMenu] = useState(false);
  const [theme, setTheme] = useState(loadTheme);
  const installable = useSyncExternalStore(onInstallOffer, installOffer, () => null);
  const [collapsed, setCollapsed] = useState(false);
  const [more, setMore] = useState(false);
  // The session just asked for, until its snapshot arrives.
  const [picked, setPicked] = useState<string | null>(null);
  const [stalled, setStalled] = useState(false);
  // How much of the session being opened has arrived, in percent; null until a large one streams.
  const [loadPct, setLoadPct] = useState<number | null>(null);
  // The New chat screen is showing, the workspace picked on it, and the request it waits on.
  const [versionSeen, setVersionSeen] = useState<string | null>(null);
  const [newChat, setNewChat] = useState(false);
  const [launchWs, setLaunchWs] = useState<string | null>(null);
  const [creating, setCreating] = useState<string | null>(null);
  const [createError, setCreateError] = useState<string | null>(null);
  const creatingRef = useRef<string | null>(null);
  const onCreated = useRef<(m: HostMsg) => void>(() => {});
  const [reconnectSnap, setReconnectSnap] = useState<ReconnectSnapshot>({
    status: "retrying",
    attempt: 0,
    noReplyStreak: 0,
    refusedStreak: 0,
    hint: "none",
    lastDetail: null,
  });
  const t = useT();
  const link = useRef<Link | null>(null);
  const protocolRef = useRef(0);
  protocolRef.current = state.protocol;
  const images = useRef<ImageLoader>(null as unknown as ImageLoader);
  if (!images.current) {
    images.current = new ImageLoader((m) => link.current?.send(m), {
      canLoad: () => canLoadImages(protocolRef.current),
    });
  }
  const reconnectLoopRef = useRef<ReconnectLoop | null>(null);
  const started = useRef(false);
  const certPersistedRef = useRef(false);
  const certReusableRef = useRef(false);
  const iceCredsRef = useRef<IceCreds | null>(null);
  const packedOfferRef = useRef<string | null>(null);
  const reconnectTokenRef = useRef<string | null>(null);
  const lastSessionRef = useRef<{ id: string; kind: SessionKind } | null>(null);
  const pendingResubscribeRef = useRef<{ id: string; kind: SessionKind } | null>(null);

  const uploads = useRef(new Uploads());
  const voiceJobs = useRef(new VoiceJobs());
  const voiceLink = useMemo(
    () => ({
      send: (m: ClientMsg) => link.current?.send(m),
      drain: () => (link.current ? link.current.drain() : Promise.reject(new Error("not connected"))),
    }),
    [],
  );
  const mode = voiceMode(state.protocol, state.voiceReady);
  const voiceApi = useMemo(() => (mode === "off" ? undefined : { mode, jobs: voiceJobs.current, link: voiceLink }), [mode, voiceLink]);
  /// Sends a picked file to the desktop and resolves with the `#path` mention it saved it under.
  const attach = useCallback(async (file: File) => {
    const l = link.current;
    if (!l) throw new Error("not connected");
    return uploads.current.upload(l, file.name, new Uint8Array(await file.arrayBuffer()));
  }, []);

  const send = useCallback((m: ClientMsg) => {
    if (!link.current) console.warn("remote: no link");
    link.current?.send(m);
    if (m.type === "send" && link.current) dispatch({ type: "sent", id: m.id, text: m.text });
  }, []);

  /// Chats seen in a `sessions` list since the page loaded.
  const listedRef = useRef(new Set<string>());

  /// A `hello` on a link that resumed in place (the desktop kept the paused connection) clears the
  /// desktop's subscription like a new link does, so the open chat is re-subscribed from the
  /// `sessions` list that follows it.
  const resubscribeAfter = useCallback((m: HostMsg) => {
    if (m.type === "hello" && lastSessionRef.current) pendingResubscribeRef.current = lastSessionRef.current;
    if (m.type === "sessions" && pendingResubscribeRef.current) {
      const target = pendingResubscribeRef.current;
      pendingResubscribeRef.current = null;
      if (stillThere(m.items, target, listedRef.current)) {
        link.current?.send({ type: "subscribe", id: target.id, kind: target.kind });
        setPicked(target.id);
        setStalled(false);
      } else {
        setPicked(null);
      }
    }
    if (m.type === "sessions") for (const s of m.items) listedRef.current.add(s.id);
  }, []);

  const startReconnect = useCallback((saved: SavedSession) => {
    let offer: Offer;
    try {
      offer = unpackOffer(saved.packedOffer);
    } catch {
      clearSaved();
      setPhase("instructions");
      return;
    }
    packedOfferRef.current = saved.packedOffer;
    reconnectTokenRef.current = saved.reconnectToken;
    lastSessionRef.current = saved.lastSession ?? null;
    pendingResubscribeRef.current = saved.lastSession ?? null;
    reconnectLoopRef.current?.stop();
    reconnectLoopRef.current = null;
    link.current?.close();
    link.current = null;
    setPrepared(null);
    setPhase("reconnect");

    const loop = new ReconnectLoop({
      initialHidden: typeof document !== "undefined" && document.visibilityState === "hidden",
      onState: (snap) => setReconnectSnap(snap),
      startAttempt: async (id) => {
        const latest = loadSaved() ?? saved;
        const savedCreds =
          latest.iceUfrag && latest.icePwd ? { ufrag: latest.iceUfrag, pwd: latest.icePwd } : undefined;
        let p: Prepared;
        try {
          p = await prepare(offer, latest.reconnectToken, savedCreds);
        } catch {
          return "failed";
        }
        if (!loop.isCurrent(id)) {
          p.dc.close();
          p.pc.close();
          return "failed";
        }
        certPersistedRef.current = p.certPersisted;
        certReusableRef.current = p.certReusable;
        iceCredsRef.current = { ufrag: p.iceUfrag, pwd: p.icePwd };
        setPrepared(p);
        // In parallel with the direct dial-back: the desktop learns where the phone is now, and
        // replies with where it is itself, which may no longer be what the QR said.
        const token = tokenFromHex(latest.reconnectToken);
        let opened = false;
        let stopHearing = () => {};
        if (offer.worker && token) {
          stopHearing = hearHostAddrs(offer.worker, token, (addrs) => addHostAddrs(p.pc, addrs));
          void postAnswerRetrying(offer.worker, token, p.answerBytes, () => !loop.isCurrent(id) || opened);
        }
        let gotHello = false;
        const attemptLink = new Link(
          p,
          {
            onStale: (s) => loop.isCurrent(id) && setLinkStale(s),
            onOpen: () => {
              if (!loop.isCurrent(id)) return;
              opened = true;
              stopHearing();
              setLinkStale(false);
              // Retrying stops on the desktop's hello, not on the channel opening.
              loop.markOpen(id);
            },
            onMessage: (m: HostMsg) => {
              if (!loop.isCurrent(id)) return;
              if (m.type === "hello") {
                gotHello = true;
                loop.markConnected(id);
                setPhase("ready");
                if (m.reconnect_token && packedOfferRef.current && certReusableRef.current) {
                  reconnectTokenRef.current = m.reconnect_token;
                  saveSession({
                    packedOffer: packedOfferRef.current,
                    reconnectToken: m.reconnect_token,
                    iceUfrag: iceCredsRef.current?.ufrag,
                    icePwd: iceCredsRef.current?.pwd,
                    lastSession: lastSessionRef.current ?? undefined,
                  }, certPersistedRef.current);
                }
              }
              // A resumed channel: the desktop cancelled the jobs when the link dropped, so none will answer.
              if (m.type === "hello") {
                voiceJobs.current.failAll("link");
                images.current.clear();
              }
              uploads.current.settle(m);
              voiceJobs.current.settle(m);
              images.current.settle(m);
              onCreated.current(m);
              resubscribeAfter(m);
              dispatch(m);
            },
            onHostDisconnect: () => {
              if (!loop.isCurrent(id)) return;
              loop.stop();
              uploads.current.failAll("disconnected");
              voiceJobs.current.failAll();
              images.current.clear();
              clearSaved();
              reconnectTokenRef.current = null;
              setPhase("closed");
            },
            onClose: () => {
              if (!loop.isCurrent(id)) return;
              uploads.current.failAll("the link closed");
              voiceJobs.current.failAll();
              images.current.clear();
              // Before hello the attempt never became the session: the same loop retries it.
              if (!gotHello) {
                loop.markClosed(id);
                return;
              }
              const current = loadSaved();
              if (current) startReconnect(current);
              else setPhase("closed");
            },
          },
          { openTimeoutMs: null },
        );
        link.current = attemptLink;
        // A fresh ICE identity cannot dial back on its own; only the relay can deliver it.
        if (!p.autoDialing && !(offer.worker && token)) return "tap_only";
        return {
          close: () => {
            stopHearing();
            attemptLink.close();
            if (link.current === attemptLink) link.current = null;
          },
          inspect: () => inspectReconnectStats(p.pc),
        };
      },
    });
    reconnectLoopRef.current = loop;
    loop.start();
  }, [resubscribeAfter]);

  // Pause reconnect retries while hidden; reset backoff and retry immediately on visible / online / network change.
  useEffect(() => {
    if (phase !== "reconnect") return;
    const onVis = () => {
      reconnectLoopRef.current?.setHidden(document.visibilityState === "hidden");
    };
    const onWake = () => {
      reconnectLoopRef.current?.onNetworkWake();
    };
    document.addEventListener("visibilitychange", onVis);
    window.addEventListener("online", onWake);
    const conn = (navigator as Navigator & { connection?: EventTarget }).connection;
    conn?.addEventListener?.("change", onWake);
    return () => {
      document.removeEventListener("visibilitychange", onVis);
      window.removeEventListener("online", onWake);
      conn?.removeEventListener?.("change", onWake);
    };
  }, [phase]);

  useEffect(() => () => reconnectLoopRef.current?.stop(), []);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const scanned = readOffer();
    // The offer holds the pairing token: keep it out of history and synced tabs.
    if (scanned !== "none") history.replaceState(null, "", location.pathname);
    if (scanned === "none") {
      const saved = loadSaved();
      if (saved) startReconnect(saved);
      return;
    }
    if (scanned === null) {
      setPhase("invalid");
      return;
    }
    clearSaved();
    packedOfferRef.current = scanned.packed;
    reconnectTokenRef.current = null;
    lastSessionRef.current = null;
    pendingResubscribeRef.current = null;
    setPhase("preparing");
    prepare(scanned.offer).then(
      (p) => {
        certPersistedRef.current = p.certPersisted;
        certReusableRef.current = p.certReusable;
        iceCredsRef.current = { ufrag: p.iceUfrag, pwd: p.icePwd };
        setPrepared(p);
        setPhase("ready");
        if (scanned.offer.worker) {
          setRelay("sending");
          void postAnswer(scanned.offer.worker, scanned.offer.sessionToken, p.answerBytes).then((ok) =>
            setRelay(ok ? "sent" : "failed"),
          );
        } else {
          setRelay(null);
        }
        link.current = new Link(p, {
          onStale: setLinkStale,
          onOpen: () => {
            setLinkStale(false);
            setPhase("awaiting");
          },
          onMessage: (m: HostMsg) => {
            if (m.type === "hello" && m.reconnect_token && packedOfferRef.current && certReusableRef.current) {
              reconnectTokenRef.current = m.reconnect_token;
              saveSession({
                packedOffer: packedOfferRef.current,
                reconnectToken: m.reconnect_token,
                iceUfrag: iceCredsRef.current?.ufrag,
                icePwd: iceCredsRef.current?.pwd,
                lastSession: lastSessionRef.current ?? undefined,
              }, certPersistedRef.current);
            }
            if (m.type === "hello") {
              voiceJobs.current.failAll("link");
              images.current.clear();
            }
            uploads.current.settle(m);
            voiceJobs.current.settle(m);
            images.current.settle(m);
            onCreated.current(m);
            resubscribeAfter(m);
            dispatch(m);
          },
          onHostDisconnect: () => {
            uploads.current.failAll("disconnected");
            voiceJobs.current.failAll();
            images.current.clear();
            clearSaved();
            reconnectTokenRef.current = null;
            setPhase("closed");
          },
          onClose: () => {
            uploads.current.failAll("the link closed");
            voiceJobs.current.failAll();
            images.current.clear();
            const saved = loadSaved();
            if (saved) startReconnect(saved);
            else setPhase("closed");
          },
        });
      },
      () => setPhase("error"),
    );
  }, [startReconnect, resubscribeAfter]);

  const connected = state.hello && phase !== "closed" && phase !== "error" && phase !== "reconnect";
  // Pairing and reconnecting need the page in front too: a screen that turns off mid-attempt
  // backgrounds the browser and stalls it.
  const keepAwake =
    connected || phase === "preparing" || phase === "ready" || phase === "awaiting" || phase === "reconnect";

  // Leaving or reloading closes the active link; warn before navigating away.
  const leaving = useRef(false);
  useEffect(() => {
    if (!connected) return;
    const warn = (e: BeforeUnloadEvent) => {
      if (leaving.current) return;
      e.preventDefault();
      e.returnValue = t("leave_warning");
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [connected, t]);
  const confirmLeave = (e: { preventDefault(): void }) => {
    if (!connected) return;
    if (window.confirm(t("leave_warning"))) leaving.current = true;
    else e.preventDefault();
  };

  // Keep the phone screen awake while connected or connecting so mobile OSes don't suspend WebRTC.
  useEffect(() => {
    if (!keepAwake) return;
    const wl = (navigator as Navigator & { wakeLock?: { request(t: "screen"): Promise<{ release(): Promise<void> }> } })
      .wakeLock;
    if (!wl) return;
    let active = true;
    let sentinel: { release(): Promise<void> } | null = null;
    const acquire = () => {
      if (!active || document.visibilityState !== "visible") return;
      wl.request("screen")
        .then((s) => {
          if (!active) {
            s.release().catch(() => {});
          } else {
            sentinel = s;
          }
        })
        .catch(() => {});
    };
    acquire();
    const onVis = () => {
      if (document.visibilityState === "visible") acquire();
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      active = false;
      document.removeEventListener("visibilitychange", onVis);
      sentinel?.release().catch(() => {});
    };
  }, [keepAwake]);

  const pick = (s: { id: string; kind: SessionKind }) => {
    setNewChat(false);
    send({ type: "subscribe", id: s.id, kind: s.kind });
    dispatch({ type: "clear_notice" });
    setPicked(s.id);
    setStalled(false);
    setMenu(false);
    lastSessionRef.current = { id: s.id, kind: s.kind };
    if (packedOfferRef.current && reconnectTokenRef.current && certReusableRef.current) {
      saveSession({
        packedOffer: packedOfferRef.current,
        reconnectToken: reconnectTokenRef.current,
        iceUfrag: iceCredsRef.current?.ufrag,
        icePwd: iceCredsRef.current?.pwd,
        lastSession: { id: s.id, kind: s.kind },
      }, certPersistedRef.current);
    }
  };

  /// Asks the desktop for a new session; its `created` reply opens it.
  const startChat = (workspace: string, what: Start) => {
    const requestId = crypto.randomUUID();
    creatingRef.current = requestId;
    setCreating(requestId);
    setCreateError(null);
    send(
      what.kind === "single"
        ? { type: "new_session", request_id: requestId, workspace_id: workspace, provider: what.provider, ...(what.model ? { model: what.model, effort: what.effort } : {}) }
        : { type: "new_multi", request_id: requestId, workspace_id: workspace, team_id: what.team },
    );
    // The desktop gives up after 20 s; a reply lost to a dropped link must not spin forever.
    setTimeout(() => {
      if (creatingRef.current !== requestId) return;
      creatingRef.current = null;
      setCreating(null);
      setCreateError(t("new_chat_no_answer"));
    }, CREATE_WAIT_MS);
  };
  onCreated.current = (m: HostMsg) => {
    if ((m.type !== "created" && m.type !== "create_failed") || m.request_id !== creatingRef.current) return;
    creatingRef.current = null;
    setCreating(null);
    if (m.type === "created") pick({ id: m.id, kind: m.kind });
    else setCreateError(m.error);
  };
  /// Asks the desktop for the page before what the open chat holds.
  const loadOlder = (cursors: OlderCursor[]) => {
    const o = state.opened;
    if (!o || o.loadingOlder || cursors.length === 0) return;
    dispatch({ type: "loading_older" });
    send({ type: "load_older", id: o.id, kind: o.kind, cursors });
  };
  /// Closes the open chat on the desktop (its window goes too) and returns to the list.
  const closeChat = () => {
    const current = lastSessionRef.current;
    if (!current) return;
    send({ type: "close", id: current.id, kind: current.kind });
    lastSessionRef.current = null;
    // A reload must not reopen it.
    if (packedOfferRef.current && reconnectTokenRef.current && certReusableRef.current) {
      saveSession({
        packedOffer: packedOfferRef.current,
        reconnectToken: reconnectTokenRef.current,
        iceUfrag: iceCredsRef.current?.ufrag,
        icePwd: iceCredsRef.current?.pwd,
      }, certPersistedRef.current);
    }
    pendingResubscribeRef.current = null;
    setPicked(null);
    dispatch({ type: "clear_opened" });
    setMenu(true);
    setCollapsed(false);
  };
  const openNewChat = () => {
    setNewChat(true);
    setCreateError(null);
    setMenu(false);
  };

  const disconnect = () => {
    setMore(false);
    uploads.current.failAll("disconnected");
    voiceJobs.current.failAll();
    images.current.clear();
    reconnectLoopRef.current?.stop();
    reconnectLoopRef.current = null;
    clearSaved();
    reconnectTokenRef.current = null;
    const current = link.current;
    link.current = null;
    current?.send({ type: "disconnect" });
    // Let the disconnect frame flush before tearing down SCTP.
    setTimeout(() => current?.close(), 80);
    setPhase("closed");
  };
  const forget = () => {
    reconnectLoopRef.current?.stop();
    reconnectLoopRef.current = null;
    clearSaved();
    reconnectTokenRef.current = null;
    packedOfferRef.current = null;
    lastSessionRef.current = null;
    pendingResubscribeRef.current = null;
    images.current.clear();
    link.current?.close();
    link.current = null;
    setPrepared(null);
    setPhase("instructions");
  };

  const opened = state.opened;
  const waiting = picked !== null && opened?.id !== picked;
  // A large session arrives in many chunks over a slow link: it has stalled only once nothing of
  // it arrived for OPEN_STALL_MS, however long the whole takes. Meanwhile the page shows how far it is.
  useEffect(() => {
    setLoadPct(null);
    if (!waiting) return;
    const since = Date.now();
    const timer = setInterval(() => {
      const p = link.current?.incoming() ?? null;
      setLoadPct(p && p.count > 1 ? Math.floor((p.received / p.count) * 100) : null);
      setStalled(Date.now() - Math.max(since, p?.at ?? 0) > OPEN_STALL_MS);
    }, 250);
    return () => clearInterval(timer);
  }, [waiting, picked]);
  const paired = phase === "preparing" || phase === "ready" || phase === "awaiting";
  // Retries that stopped (by hand, refused or given up) are not "Reconnecting".
  const retrying = phase === "reconnect" && !["stopped", "gave_up", "refused", "tap_only"].includes(reconnectSnap.status);
  const reconnecting = connected ? linkStale : retrying;
  const label = reconnecting
    ? t("status_reconnecting")
    : connected
      ? t("status_connected")
      : phase === "awaiting"
        ? t("status_confirm")
        : paired
          ? t("status_pairing")
          : t("status_not_connected");
  const dot = reconnecting ? "approval busy" : connected ? "running" : paired ? "approval" : "error";
  // The title bar names the chat on screen; its second line is the connection while that has a problem.
  const chat = connected && !newChat && !waiting ? opened : null;
  const summary = chat ? state.sessions.find((s) => s.id === chat.id) : undefined;
  const healthy = connected && !linkStale;
  const single = chat?.kind === "single" ? chat.thread : null;
  const closeSession = () => {
    setMore(false);
    // Always ask: a running turn stops with the session.
    const status = single?.status ?? summary?.status;
    if (!window.confirm(t(status === "streaming" || status === "starting" ? "close_running" : "close_confirm"))) return;
    closeChat();
  };

  let main;
  if (connected && newChat && state.launchers) {
    main = (
      <NewChat
        launchers={state.launchers}
        workspace={launchWs}
        onWorkspace={setLaunchWs}
        busy={creating !== null}
        error={createError}
        onStart={startChat}
      />
    );
  } else if (connected) {
    main = waiting ? (
      <div className="card plain">
        {!(state.notice || stalled) && <span className="spinner" role="status" aria-label={t("loading_session")} />}
        <p className={state.notice || stalled ? "alert" : "muted"}>
          {state.notice || stalled ? state.notice || t("open_failed") : t("loading_session")}
        </p>
        {loadPct !== null && !state.notice && (
          <div className="load-progress" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={loadPct}>
            <div className="load-bar">
              <span style={{ width: `${loadPct}%` }} />
            </div>
            <span className="muted small">{loadPct}%</span>
          </div>
        )}
      </div>
    ) : opened ? (
      <ImageProvider api={images.current}>
        <ChatView
          summary={state.sessions.find((s) => s.id === opened.id)}
          opened={opened}
          protocol={state.protocol}
          send={send}
          attach={state.protocol >= 2 ? attach : undefined}
          loadOlder={state.protocol >= 3 ? loadOlder : undefined}
          voice={voiceApi}
        />
      </ImageProvider>
    ) : (
      <div className="card plain">
        <Providers caption={t("select_session")} />
      </div>
    );
  } else if (phase === "reconnect") {
    main = (
      <Reconnect
        prepared={prepared}
        snapshot={reconnectSnap}
        onStop={() => reconnectLoopRef.current?.stop()}
        onRetry={() => {
          if (reconnectLoopRef.current) {
            reconnectLoopRef.current.start();
          } else {
            const current = loadSaved();
            if (current) startReconnect(current);
          }
        }}
        onForget={forget}
      />
    );
  } else if (paired) {
    main = <Pairing phase={phase} prepared={prepared} sas={prepared?.sas ?? null} relay={relay} />;
  } else {
    main = <Welcome phase={phase as "instructions" | "invalid" | "closed" | "error"} />;
  }

  return (
    <div className="app">
      <header className="topbar">
        <button
          className="icon top-action"
          onClick={() => {
            setMenu((v) => !v);
            setCollapsed((v) => !v);
          }}
          aria-label={t("sessions_aria")}
          title={t("sessions_aria")}
        >
          <ChatsIcon />
        </button>
        <div className="bar-title">
          <b>{chat ? summary?.title || t("session") : "Xade Code"}</b>
          <span className={`bar-sub${healthy ? "" : ` ${dot.split(" ")[0]}`}`} title={label}>
            <span className={`dot ${dot}`} role="img" aria-label={label} />
            <span>{(healthy && summary?.workspace) || label}</span>
          </span>
        </div>
        {single && state.protocol >= 8 && single.status !== "closed" && (
          <AutoButton on={single.autoMode} onToggle={() => send({ type: "set_auto_mode", session_id: chat!.id, on: !single.autoMode })} />
        )}
        {connected && state.launchers && (
          <button className="icon top-action" onClick={openNewChat} aria-label={t("new_chat")} title={t("new_chat")}>
            <NewChatIcon />
          </button>
        )}
        <div className="more">
          <button className="icon" onClick={() => setMore((v) => !v)} aria-label={t("menu_aria")} aria-haspopup="menu" aria-expanded={more}>
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
              <path d="M4 7h16M4 12h16M4 17h16" />
            </svg>
          </button>
          {more && (
            <>
              <div className="scrim-menu" onClick={() => setMore(false)} />
              <div className="dropdown" role="menu">
                <a
                  role="menuitem"
                  href={href("/")}
                  onClick={(e) => {
                    confirmLeave(e);
                    setMore(false);
                  }}
                >
                  <MenuIcon name="home" />
                  {t("menu_home")}
                </a>
                {installable && (
                  <button
                    role="menuitem"
                    onClick={() => {
                      install();
                      setMore(false);
                    }}
                  >
                    <MenuIcon name="install" />
                    {t("install_app")}
                  </button>
                )}
                {chat && state.protocol >= 3 && (
                  <button role="menuitem" onClick={closeSession}>
                    <MenuIcon name="close" />
                    {t("close_session")}
                  </button>
                )}
                <div className="theme-pick" role="group" aria-label={t("theme_label")}>
                  <span className="muted small">{t("theme_label")}</span>
                  <div>
                    {THEMES.map((x) => (
                      <button
                        key={x}
                        role="menuitemradio"
                        aria-checked={theme === x}
                        onClick={() => {
                          saveTheme(x);
                          setTheme(x);
                        }}
                      >
                        <MenuIcon name={x} />
                        {t(`theme_${x}`)}
                      </button>
                    ))}
                  </div>
                </div>
                {connected && (
                  <button role="menuitem" className="danger" onClick={disconnect}>
                    <MenuIcon name="disconnect" />
                    {t("disconnect")}
                  </button>
                )}
              </div>
            </>
          )}
        </div>
      </header>
      <InstallBanner />
      {connected && state.desktopVersion && versionSeen !== state.desktopVersion && versionGap(PAGE_VERSION, state.desktopVersion) !== "match" && (
        <div className="banner version-banner" role="status">
          <span>
            {t(versionGap(PAGE_VERSION, state.desktopVersion) === "update_desktop" ? "version_update_desktop" : "version_reload_page", {
              page: PAGE_VERSION,
              desktop: state.desktopVersion,
            })}
          </span>
          <span className="banner-actions">
            {versionGap(PAGE_VERSION, state.desktopVersion) === "reload_page" && (
              <button
                onClick={() => {
                  leaving.current = true;
                  location.reload();
                }}
              >{t("version_reload")}</button>
            )}
            <button onClick={() => setVersionSeen(state.desktopVersion)}>{t("version_dismiss")}</button>
          </span>
        </div>
      )}
      <div className="body">
        {!(connected && opened && !newChat) && <WaveGrid />}
        <Sidebar
          sessions={state.sessions}
          activeId={newChat ? null : (opened?.id ?? null)}
          open={menu}
          collapsed={collapsed}
          connected={connected}
          onPick={pick}
          onClose={() => setMenu(false)}
        />
        <main className={`work${connected && opened && !newChat ? "" : " grid-bg"}`}>{main}</main>
      </div>
    </div>
  );
}
