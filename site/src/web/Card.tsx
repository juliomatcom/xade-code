import { useState } from "react";
import { CardPicture } from "./Image.tsx";
import { checkGroups, shownCheckStatus } from "./cards.ts";
import type { ShownCheckStatus } from "./cards.ts";
import { useT } from "./useT.ts";
import type { RemoteCard } from "./types.ts";

function checkClass(status: ShownCheckStatus): string {
  if (status === "failed") return "check-failed";
  if (status === "passed") return "check-passed";
  if (status === "out_of_date") return "check-warn";
  return "check-grey";
}

/// A row's mark: a spinner while its check runs, otherwise a dot.
function CheckMark({ status }: { status: ShownCheckStatus }) {
  if (status === "running") return <i className="check-running" aria-hidden="true" />;
  return <i className={checkClass(status)} />;
}

/// One finished turn's result card in the transcript: picture on top, summary row below,
/// checks and files on tap.
export function TurnCard({
  card,
  staleBefore,
  filesBefore,
}: {
  card: RemoteCard;
  staleBefore?: number | null;
  filesBefore?: number | null;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const hasChecks = card.checks.length > 0;
  const hasFiles = card.files.length > 0 || card.files_more > 0;
  const hasRow = hasChecks || card.checks_off || hasFiles;
  const hasPicture = Boolean(card.picture);
  if (!hasRow && !hasPicture) return null;
  const totalFiles = card.files.length + card.files_more;
  const added = card.added;
  const removed = card.removed;
  return (
    <div className="rcard">
      {hasPicture && (
        <CardPicture
          afterId={card.picture!}
          beforeId={card.picture_before}
          alt={t("card_picture_alt")}
        />
      )}
      {hasRow && (
        <button type="button" className="rhead" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          <span className="rchecks">
            {hasChecks ? (
              <>
                {checkGroups(card.checks, staleBefore, filesBefore).map(({ state, names }) => (
                  <span className="ck ck-count" key={state} title={names.join("\n")}>
                    {state === "running" ? (
                      <span className="spinner small-spinner" role="status" aria-label={t("card_checks_running")} />
                    ) : (
                      <CheckMark status={state} />
                    )}
                    {t(`card_count_${state}`, { n: names.length })}
                  </span>
                ))}
              </>
            ) : card.checks_off ? (
              <span className="ck">
                <i className="check-grey" />
                <span className="ck-name">{t("card_checks_off")}</span>
              </span>
            ) : null}
          </span>
          <span className="rtotals">
            {hasFiles && (
              <>
                <span>{totalFiles === 1 ? t("card_files_one", { n: totalFiles }) : t("card_files_many", { n: totalFiles })}</span>
                <b className="add">+{added}</b>
                <b className="del">−{removed}</b>
              </>
            )}
            <span className="chev2" aria-hidden="true">
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                <path d="M6 9l6 6 6-6" />
              </svg>
            </span>
          </span>
        </button>
      )}
      {open && hasRow && (
        <div className="rbody">
          {(hasChecks || card.checks_off) && (
            <div className="rchecks-list">
              {hasChecks ? (
                card.checks.map((c, i) => (
                  <div className="rcheck" key={i}>
                    <CheckMark status={shownCheckStatus(c, staleBefore, filesBefore)} />
                    <span className="rcheck-name">{c.name}</span>
                    {c.status === "stopped" && <span className="muted small">{t("card_check_stopped")}</span>}
                    {c.description && <span className="muted small">{c.description}</span>}
                  </div>
                ))
              ) : (
                <div className="rcheck">
                  <i className="check-grey" />
                  <span className="muted">{t("card_checks_off")}</span>
                </div>
              )}
            </div>
          )}
          {hasFiles && (
            <div className="rfiles">
              {card.files.map((f, i) => (
                <div key={i}>
                  <span className="rpath">{f.path}</span>
                  {(f.owner === "shared" || f.owner === "unknown") && (
                    <small className="rtag">{f.owner === "shared" ? t("card_shared") : t("card_unknown")}</small>
                  )}
                  <b className="add">+{f.added}</b>
                  <b className="del">−{f.removed}</b>
                </div>
              ))}
              {card.files_more > 0 && (
                <div className="rmore">{t("card_files_more", { n: card.files_more })}</div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
