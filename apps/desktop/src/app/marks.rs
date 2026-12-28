//! Starts the work behind the editors' change marks: the HEAD text and the line diff, both off
//! the UI thread, their answers tagged so stale ones drop (`editor::marks::ChangeMarks`).

use super::*;
use crate::workspace::editor::marks::{self, Next};

impl App {
    /// Once per frame: loads the bases and runs the diffs the open editors are due for.
    pub(super) fn tick_change_marks(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let mut loads = Vec::new();
        let mut wait: Option<Duration> = None;
        for (&id, vm) in &mut self.editors.map {
            let Some(path) = vm.path.as_deref() else {
                vm.marks.clear();
                continue;
            };
            // Images, a file still being read and a Markdown Preview show no text to mark.
            if !vm.is_editable() {
                continue;
            }
            match vm.marks.next(path, vm.revision, vm.dirty, now) {
                Next::Nothing => {}
                Next::LoadBase(gen) => loads.push((id, gen, path.to_path_buf())),
                Next::Wait(d) => wait = Some(wait.map_or(d, |w| w.min(d))),
                Next::Diff(gen, base) => {
                    let (text, revision) = (vm.text.clone(), vm.revision);
                    let bridge = self.bridge.clone();
                    self.rt.spawn_blocking(move || {
                        let deadline = Instant::now() + marks::DIFF_BUDGET;
                        let marks = marks::line_marks(&base, &text, deadline);
                        bridge.send(UiMsg::ChangeMarks {
                            id,
                            gen,
                            revision,
                            marks,
                        });
                    });
                }
            }
        }
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
        for (id, gen, path) in loads {
            let root = path
                .parent()
                .and_then(|dir| self.workspace_in_dir(dir))
                .map(|(_, root)| root);
            let bridge = self.bridge.clone();
            self.rt.spawn(async move {
                let base = marks::load_base(path, root).await;
                bridge.send(UiMsg::HeadBase {
                    id,
                    gen,
                    base: Box::new(base),
                });
            });
        }
    }
}
