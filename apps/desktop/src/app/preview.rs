//! Preview windows: opening, focusing, draining view requests, and closing with their owner.

use super::*;
use crate::windows::preview::{PreviewContent, PreviewId, PreviewVm};

impl App {
    /// Opens `content` in a preview window, or focuses the one already showing it.
    pub(crate) fn open_preview(&mut self, content: PreviewContent) -> PreviewId {
        if let Some(id) = self
            .previews
            .iter()
            .find_map(|(id, vm)| vm.content.same_preview(&content).then_some(*id))
        {
            if let Some(vm) = self.previews.get_mut(&id) {
                vm.update_content(content);
            }
            self.focus(WindowKind::Preview(id));
            self.bridge.ctx.request_repaint();
            return id;
        }
        let id = PreviewId(self.next_preview);
        self.next_preview += 1;
        if let Some(card) = content.canvas_card_key() {
            self.media.canvases.live.set_preview_open(card, true);
            // Keep the card's last live frame as its picture while the window owns the page.
            if let Some(image) = self.media.canvases.live.last_good(card) {
                let key = crate::chat::canvas::snapshot_key(
                    card.source_hash,
                    self.bridge.ctx.pixels_per_point(),
                );
                self.media
                    .canvases
                    .store_live_frame(&self.bridge.ctx, key, image);
            }
        }
        self.previews.insert(id, PreviewVm::new(content));
        self.focus(WindowKind::Preview(id));
        self.bridge.ctx.request_repaint();
        id
    }

    /// Opens or focuses every preview the views asked for this frame.
    pub(super) fn drain_preview_requests(&mut self) {
        for content in self.media.take_preview_requests() {
            self.open_preview(content);
        }
    }

    pub fn close_preview_window(&mut self, id: PreviewId) {
        let Some(vm) = self.previews.remove(&id) else {
            return;
        };
        if let Some(card) = vm.content.canvas_card_key() {
            self.media.canvases.live.set_preview_open(card, false);
        }
        self.drop_window(WindowKind::Preview(id));
    }

    /// Closes every preview whose owner is `owner`.
    pub(super) fn close_previews_for_owner(&mut self, owner: ShaderOwner) {
        let ids: Vec<PreviewId> = self
            .previews
            .iter()
            .filter_map(|(id, vm)| (vm.content.owner() == owner).then_some(*id))
            .collect();
        for id in ids {
            self.close_preview_window(id);
        }
    }
}
