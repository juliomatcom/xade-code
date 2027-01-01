import type { Effort, LaunchProvider } from "./types.ts";

/// What a solo session on `provider` starts with: the model and thinking level picked here, else
/// the ones the desktop would use. A level the model does not take falls back to its default.
export function soloChoice(provider: LaunchProvider | undefined, model: string | null, effort: Effort | null) {
  const models = provider?.models ?? [];
  const found = models.find((m) => m.id === model) ?? models.find((m) => m.id === provider?.next_model);
  const efforts = found?.efforts ?? [];
  const wanted = effort ?? provider?.next_effort ?? "default";
  return {
    /// Empty: the desktop decides (it did not say which model is next).
    model: found?.id ?? "",
    label: found ? found.label || found.id : "",
    efforts,
    effort: efforts.includes(wanted) ? wanted : ("default" as Effort),
  };
}
