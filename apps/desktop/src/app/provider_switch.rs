//! A single session moving to another provider: what the window asks for and how the reply lands.

use tokio::sync::mpsc::UnboundedSender;
use xade_core::{Effort, ProviderId, Session, SessionId, SessionOrigin, SessionStatus};
use xade_runtime::{HandoffNote, ManagerCmd};

use super::errors::ErrorReport;
use super::{App, SessionVm};

/// A provider change on its way: the window shows the target at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switching {
    pub provider: ProviderId,
    pub model_id: String,
    pub effort: Effort,
    /// How many messages the session had, all written before the change.
    written: usize,
}

/// Why the session cannot move to another provider now, or `None` when it can.
pub(crate) fn switch_blocker(vm: &SessionVm) -> Option<&'static str> {
    let t = &crate::i18n::t().windows;
    // A failed turn (no quota left, say) is a reason to change, not one against it.
    let quiet = matches!(vm.status, SessionStatus::Idle | SessionStatus::Error(_));
    if vm.session.origin != SessionOrigin::Xade {
        Some(t.session_switch_imported)
    } else if !quiet || vm.background > 0 || vm.rewind.sending || vm.rewind.busy {
        Some(t.session_switch_busy)
    } else {
        None
    }
}

/// Asks for the change. Nothing starts until the next message.
pub(crate) fn switch_provider(
    vm: &mut SessionVm,
    cmd_tx: &UnboundedSender<ManagerCmd>,
    provider: ProviderId,
    model_id: String,
    effort: Effort,
) {
    let _ = cmd_tx.send(ManagerCmd::SwitchProvider {
        session_id: vm.session.id,
        provider,
        model_id: model_id.clone(),
        effort,
    });
    vm.switching = Some(Switching {
        provider,
        model_id,
        effort,
        written: vm.messages.len(),
    });
}

impl App {
    pub(super) fn on_provider_switched(
        &mut self,
        session: Session,
        from: ProviderId,
        handoff: Option<HandoffNote>,
    ) {
        let id = session.id;
        self.note_model_choice((
            session.provider_id,
            session.model_id.clone(),
            session.effort,
        ));
        self.computer.forget(id);
        if let Some(vm) = self.sessions.get_mut(&id) {
            // A message sent since is the new provider's.
            let written = vm.switching.take().map_or(vm.messages.len(), |s| s.written);
            for m in vm.messages.iter_mut().take(written) {
                m.provider_id.get_or_insert(from);
            }
            (vm.sent_model, vm.sent_effort) = super::sessions::sent_choice(&session);
            vm.session = session;
            vm.handoff = handoff;
            vm.computer_on = false;
            vm.computer_waits = false;
            // Read from the other provider's transcript file.
            vm.sync = Default::default();
            vm.error = None;
            if matches!(vm.status, SessionStatus::Error(_)) {
                vm.status = SessionStatus::Idle;
            }
        }
        self.refresh_cards();
    }

    pub(super) fn on_provider_switch_failed(&mut self, id: SessionId, error: String) {
        if let Some(vm) = self.sessions.get_mut(&id) {
            vm.switching = None;
        }
        let title = crate::i18n::t().app.err_switch_provider;
        self.report(ErrorReport::new(title, error));
    }
}
