import type { TFunction } from "i18next";
import { bench, times } from "./benchmarks";

const [xade, t3] = bench.download.values;

// The questions and answers, in the active language.
export function getFaq(t: TFunction): [string, string][] {
  return [
    [t("home.faq.items.what.q"), t("home.faq.items.what.a")],
    [t("home.faq.items.free.q"), t("home.faq.items.free.a")],
    [t("home.faq.items.t3.q"), t("home.faq.items.t3.a", { xade, t3, times: times("download", 1) })],
    [t("home.faq.items.multiVsT3.q"), t("home.faq.items.multiVsT3.a")],
    [t("home.faq.items.agents.q"), t("home.faq.items.agents.a")],
    [t("home.faq.items.privacy.q"), t("home.faq.items.privacy.a")],
    [t("home.faq.items.accountSafety.q"), t("home.faq.items.accountSafety.a")],
    [t("home.faq.items.handoff.q"), t("home.faq.items.handoff.a")],
    [t("home.faq.items.multi.q"), t("home.faq.items.multi.a")],
    [t("home.faq.items.broadcasts.q"), t("home.faq.items.broadcasts.a")],
    [t("home.faq.items.keys.q"), t("home.faq.items.keys.a")],
    [t("home.faq.items.platforms.q"), t("home.faq.items.platforms.a")],
    [t("home.faq.items.fast.q"), t("home.faq.items.fast.a")],
    [t("home.faq.items.review.q"), t("home.faq.items.review.a")],
    [t("home.faq.items.remote.q"), t("home.faq.items.remote.a")],
  ];
}
