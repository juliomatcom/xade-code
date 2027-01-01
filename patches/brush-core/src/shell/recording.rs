//! Shell methods for pipeline recording.

use std::sync::{Arc, Mutex, PoisonError};

use brush_parser::Token;

use crate::recording::{RecordedPipeline, RecordingState};
use crate::{Shell, extensions};

impl<SE: extensions::ShellExtensions> Shell<SE> {
    /// Starts recording pipelines for `source_text`, clearing any previous recording.
    /// Only pipelines at the current call-stack depth are recorded.
    pub fn start_recording(&mut self, source_text: impl Into<Arc<str>>) {
        let source: Arc<str> = source_text.into();
        let tokens: Arc<[Token]> = brush_parser::tokenize_str(&source)
            .unwrap_or_default()
            .into();
        self.recording = Some(RecordingState {
            source,
            tokens,
            depth: self.call_stack.depth(),
        });
        self.recorded_pipelines = Arc::new(Mutex::new(Vec::new()));
    }

    /// Stops recording, keeping already recorded pipelines for draining.
    pub fn stop_recording(&mut self) {
        self.recording = None;
    }

    /// Returns whether a recording session is active.
    pub const fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Drains the pipelines recorded since recording started.
    pub fn take_recorded_pipelines(&mut self) -> Vec<RecordedPipeline> {
        let mut guard = self
            .recorded_pipelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard)
    }

    pub(crate) fn is_recording_at_current_depth(&self) -> bool {
        self.recording
            .as_ref()
            .is_some_and(|state| self.call_stack.depth() == state.depth)
    }

    pub(crate) fn recording_stage_commands(
        &self,
        pipeline: &brush_parser::ast::Pipeline,
    ) -> Option<Vec<String>> {
        let state = self.recording.as_ref()?;
        if self.call_stack.depth() != state.depth {
            return None;
        }
        crate::recording::pipeline_stage_commands(pipeline, &state.source, &state.tokens)
    }

    pub(crate) fn record_pipeline(&self, pipeline: RecordedPipeline) {
        if !self.is_recording_at_current_depth() {
            return;
        }
        let mut guard = self
            .recorded_pipelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.push(pipeline);
    }
}
