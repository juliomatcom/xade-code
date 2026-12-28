//! The messages a rewind just erased, shown for a moment while they fade out, bottom first. They
//! are copies, not part of the session: no search, no buttons, nothing reacts to the pointer.

use std::path::Path;

use egui_commonmark::CommonMarkCache;
use xade_core::{Message, ProviderId, Role, SessionId};

use super::{assistant, avatar_provider, row, user_bubble, with_time};
use crate::agents::memory::card::{self, Chat};
use crate::agents::memory::Place;
use crate::chat::media::MediaCache;
use crate::chat::rich::blocks::RichBlocksCache;
use crate::chat::rich::message::RichView;
use crate::chat::rich::path_links::PathLinks;
use crate::chat::shader::ShaderOwner;
use crate::ui::fade_out::FadeOut;

/// What drawing a message needs from the session.
pub(super) struct Surroundings<'a> {
    pub md_cache: &'a mut CommonMarkCache,
    pub path_links: &'a mut PathLinks,
    pub rich_blocks: &'a mut RichBlocksCache,
    pub media: &'a MediaCache,
    pub cwd: &'a Path,
    pub place: &'a Place,
    pub provider: ProviderId,
    pub session_id: SessionId,
    pub shader_owner: ShaderOwner,
}

/// Draws the fading messages at the end of the transcript.
pub(super) fn show(ui: &mut egui::Ui, fading: &FadeOut<Message>, now: f64, s: Surroundings<'_>) {
    let Surroundings {
        md_cache,
        path_links,
        rich_blocks,
        media,
        cwd,
        place,
        provider,
        session_id,
        shader_owner,
    } = s;
    for (i, m) in fading.items().iter().enumerate() {
        let alpha = fading.alpha(i, now);
        let rect = ui
            .scope(|ui| {
                ui.set_opacity(alpha);
                row(ui, |ui| match m.role {
                    Role::User => {
                        let _ = with_time(ui, m.created_at, |ui| {
                            user_bubble(ui, md_cache, path_links, media, cwd, shader_owner, m, None)
                        });
                    }
                    Role::Assistant => {
                        let _ = with_time(ui, m.created_at, |ui| {
                            assistant(ui, avatar_provider(m, provider), |ui| {
                                let mut view = RichView {
                                    md_cache,
                                    links: path_links,
                                    blocks: rich_blocks,
                                    media,
                                    cwd,
                                    find: None,
                                    shader_owner,
                                    skip_media: &[],
                                    hide_checks: false,
                                };
                                let chat = Chat {
                                    place,
                                    session_id: Some(session_id),
                                    multi_id: None,
                                };
                                card::message(ui, &mut view, &chat, m.id, &m.content_text)
                            })
                        });
                    }
                    _ => {}
                });
            })
            .response
            .rect;
        // Added last, so it takes the pointer before anything drawn under it.
        ui.interact(
            rect,
            ui.scope_id().with(("fading message", m.id)),
            egui::Sense::click_and_drag(),
        );
        ui.add_space(6.0);
    }
}
