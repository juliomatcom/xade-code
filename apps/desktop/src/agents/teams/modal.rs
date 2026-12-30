//! The Teams dialog: the saved teams on the left, and the picked one's members, instructions
//! and memory on the right. Everything it shows comes from the runtime's reports; it reads and
//! writes no file itself.

use std::path::PathBuf;

use egui::RichText;
#[cfg(test)]
use xade_core::format_team_roles;
use xade_core::memory::MAX_SCOPE_BYTES;
use xade_core::{
    clean_role, format_team_instructions, join_team_instructions, lead_rule, resolve_style,
    role_snapshot, split_team_instructions, unknown_handles, validate_team, Effort, MemberRole,
    MemoryScope, SavedTeam, SavedTeamMember, TeamId, TeamInstructions, TeamStyle, WorkspaceId,
    BUILT_IN_ROLES, LEAD_ROLE,
};
use xade_runtime::{ManagerCmd, TeamRef};

use crate::agents::memory::Place;
use crate::agents::teams;
use crate::app::dialogs::delete::{PendingDelete, PendingDeleteTarget};
use crate::app::App;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::ui::loading;
use crate::windows::multi::modal::{self, Columns, MemberFields};

mod flow;
mod state;
mod templates;
#[cfg(test)]
mod tests;
mod view;
pub(crate) mod workflow;

pub use state::*;
pub(crate) use templates::Template;
pub use view::*;
