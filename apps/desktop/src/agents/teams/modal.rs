//! The Teams dialog: the saved teams on the left, and the picked one's members, instructions
//! and memory on the right. Everything it shows comes from the runtime's reports; it reads and
//! writes no file itself.

use std::path::PathBuf;

use egui::RichText;
use xade_core::memory::MAX_SCOPE_BYTES;
use xade_core::{
    join_team_instructions, split_team_instructions, validate_team, Effort, MemoryScope, SavedTeam,
    SavedTeamMember, TeamId, TeamInstructions, WorkspaceId,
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

mod improve;
mod state;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use improve::ImproveState;
pub use state::*;
pub use view::*;
