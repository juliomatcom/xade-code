//! Pipeline recording for embedders that need to observe executed shell pipelines.
//!
//! Recording is opt-in per shell. Once started with the user command's source text, only
//! pipelines executed at that call-stack depth are recorded; nested functions, sourced
//! files, command substitutions, traps and eval bodies are left out. Non-final stages keep
//! the last 8 KiB of their piped output in a live ring buffer.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use brush_parser::ast::{self, SourceLocation as _};
use brush_parser::Token;

/// Number of trailing bytes captured from a non-final stage's pipe.
pub(crate) const TEE_CAPTURE_BYTES: usize = 8192;

/// One pipeline recorded while recording was enabled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedPipeline {
    /// The shell's working directory when the pipeline started.
    pub cwd: String,
    /// The pipeline's stages, in command order.
    pub stages: Vec<RecordedStage>,
}

/// One stage of a recorded pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedStage {
    /// Exact source text of the stage command.
    pub cmd: String,
    /// The stage's exit status, when known.
    pub exit: Option<i32>,
    /// The last 8 KiB of a non-final stage's piped output (lossy UTF-8); `None` for the
    /// final stage.
    pub out: Option<String>,
    /// Whether more than 8 KiB flowed through a non-final stage's pipe, or its tee was still
    /// active when the pipeline finished.
    pub cut: bool,
}

/// Recording session state: the recorded source, its tokens (tokenized once), and the
/// call-stack depth that belongs to the recorded command.
#[derive(Clone)]
pub(crate) struct RecordingState {
    pub source: Arc<str>,
    pub tokens: Arc<[Token]>,
    pub depth: usize,
}

/// Live capture buffer shared by the tee thread and the recorder.
#[derive(Default)]
pub(crate) struct TeeBuffer {
    ring: VecDeque<u8>,
    total: usize,
    done: bool,
}

/// Shared slot where the tee thread appends bytes live.
pub(crate) type TeeSlot = Arc<Mutex<TeeBuffer>>;

/// Reads the tee's captured tail without waiting for its thread to finish.
pub(crate) fn snapshot_tee(slot: &TeeSlot) -> (String, bool) {
    let state = slot.lock().unwrap_or_else(PoisonError::into_inner);
    let bytes: Vec<u8> = state.ring.iter().copied().collect();
    let out = String::from_utf8_lossy(&bytes).into_owned();
    let cut = state.total > TEE_CAPTURE_BYTES || !state.done;
    (out, cut)
}

fn push_tee_bytes(state: &mut TeeBuffer, bytes: &[u8]) {
    let read = bytes.len();
    state.total = state.total.saturating_add(read);
    if read >= TEE_CAPTURE_BYTES {
        state.ring.clear();
        state.ring.extend(bytes);
    } else {
        if state.ring.len() + read > TEE_CAPTURE_BYTES {
            let overflow = state.ring.len() + read - TEE_CAPTURE_BYTES;
            state.ring.drain(..overflow);
        }
        state.ring.extend(bytes);
    }
}

/// Interposes a pipe reader between the upstream stage and `writer`, forwarding raw bytes
/// untouched while recording the last 8 KiB into a shared live buffer. Stops reading as
/// soon as the downstream writer fails (for example after `head` closes the pipe), so
/// upstream gets SIGPIPE instead of being drained.
pub(crate) fn spawn_tee<R, W>(mut reader: R, mut writer: W) -> TeeSlot
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let slot: TeeSlot = Arc::new(Mutex::new(TeeBuffer::default()));
    let thread_slot = Arc::clone(&slot);
    std::thread::spawn(move || {
        let mut buf = [0_u8; TEE_CAPTURE_BYTES];
        loop {
            let read = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => count,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let bytes = &buf[..read];
            {
                let mut state = thread_slot.lock().unwrap_or_else(PoisonError::into_inner);
                push_tee_bytes(&mut state, bytes);
            }
            if writer.write_all(bytes).is_err() {
                // Downstream closed: stop reading and drop the read end immediately.
                break;
            }
        }
        let mut state = thread_slot.lock().unwrap_or_else(PoisonError::into_inner);
        state.done = true;
    });
    slot
}

const BOUNDARY_WORDS: [&str; 17] = [
    "then", "do", "else", "elif", "if", "while", "until", "for", "case", "esac", "fi", "done",
    "in", "{", "}", "!", "time",
];

fn is_pipe_operator(token: &Token) -> bool {
    matches!(token, Token::Operator(op, _) if op == "|" || op == "|&")
}

fn is_newline_operator(token: &Token) -> bool {
    matches!(token, Token::Operator(op, _) if op == "\n" || op == "\r\n")
}

fn is_boundary(token: &Token) -> bool {
    match token {
        Token::Operator(op, _) => {
            matches!(
                op.as_str(),
                ";" | "&&" | "||" | "&" | "\n" | "\r\n" | "(" | ")" | "|" | "|&"
            )
        }
        Token::Word(word, _) => BOUNDARY_WORDS.contains(&word.as_str()),
    }
}

fn anchor_tokens(tokens: &[Token], span: &crate::SourceSpan) -> Option<(usize, usize)> {
    let mut first = None;
    let mut last = None;
    for (index, token) in tokens.iter().enumerate() {
        let loc = token.location();
        if loc.end.byte_offset > span.start.byte_offset
            && loc.start.byte_offset < span.end.byte_offset
        {
            if first.is_none() {
                first = Some(index);
            }
            last = Some(index);
        }
    }
    first.zip(last)
}

fn slice_tokens(
    source: &str,
    tokens: &[Token],
    start: usize,
    end: usize,
) -> Option<String> {
    let start_offset = tokens.get(start)?.location().start.byte_offset;
    let end_offset = tokens.get(end)?.location().end.byte_offset;
    source.get(start_offset..end_offset).map(str::to_owned)
}

fn command_has_heredoc(command: &ast::Command) -> bool {
    fn has_heredoc(items: &[ast::CommandPrefixOrSuffixItem]) -> bool {
        items.iter().any(|item| {
            matches!(
                item,
                ast::CommandPrefixOrSuffixItem::IoRedirect(ast::IoRedirect::HereDocument(..))
            )
        })
    }
    match command {
        ast::Command::Simple(simple) => {
            simple
                .prefix
                .as_ref()
                .is_some_and(|prefix| has_heredoc(&prefix.0))
                || simple
                    .suffix
                    .as_ref()
                    .is_some_and(|suffix| has_heredoc(&suffix.0))
        }
        ast::Command::Compound(_, Some(redirects)) => redirects
            .0
            .iter()
            .any(|redirect| matches!(redirect, ast::IoRedirect::HereDocument(..))),
        _ => false,
    }
}

fn push_command_words<'a>(words: &mut Vec<&'a str>, items: &'a [ast::CommandPrefixOrSuffixItem]) {
    for item in items {
        match item {
            ast::CommandPrefixOrSuffixItem::Word(word)
            | ast::CommandPrefixOrSuffixItem::AssignmentWord(_, word) => {
                words.push(word.value.as_str());
            }
            _ => {}
        }
    }
}

fn simple_command_words(simple: &ast::SimpleCommand) -> Vec<&str> {
    let mut words = Vec::new();
    if let Some(word) = &simple.word_or_name {
        words.push(word.value.as_str());
    }
    if let Some(prefix) = &simple.prefix {
        push_command_words(&mut words, &prefix.0);
    }
    if let Some(suffix) = &simple.suffix {
        push_command_words(&mut words, &suffix.0);
    }
    words
}

fn stage_matches_source(tokens: &[Token], span: &crate::SourceSpan) -> bool {
    let start_ok = tokens
        .iter()
        .any(|token| token.location().start.byte_offset == span.start.byte_offset);
    let end_ok = tokens
        .iter()
        .any(|token| token.location().end.byte_offset == span.end.byte_offset);
    start_ok && end_ok
}

fn stage_words_match(command: &ast::Command, tokens: &[Token]) -> bool {
    let ast::Command::Simple(simple) = command else {
        return true;
    };
    let token_texts: Vec<&str> = tokens.iter().map(Token::to_str).collect();
    simple_command_words(simple)
        .iter()
        .all(|word| token_texts.iter().any(|token| token == word))
}

fn stage_span_matches_printer(stage: &ast::Command, source: &str) -> bool {
    let Some(span) = stage.location() else {
        return false;
    };
    source
        .get(span.start.byte_offset..span.end.byte_offset)
        .is_some_and(|text| text == stage.to_string())
}

fn heredoc_boundary_offset(tokens: &[Token], start_offset: usize, source_len: usize) -> usize {
    tokens
        .iter()
        .filter_map(|token| match token {
            Token::Operator(op, _)
                if matches!(
                    op.as_str(),
                    ";" | "&&" | "||" | "&" | "\n" | "\r\n" | "|" | "|&"
                ) =>
            {
                let offset = token.location().start.byte_offset;
                (offset >= start_offset).then_some(offset)
            }
            _ => None,
        })
        .min()
        .unwrap_or(source_len)
}

/// Returns the exact source text of each stage of `pipeline`, using the recording's source
/// and pre-tokenized tokens. Returns `None` when the pipeline does not come from the
/// recorded source (for example an `eval` body).
pub(crate) fn pipeline_stage_commands(
    pipeline: &ast::Pipeline,
    source: &str,
    tokens: &[Token],
) -> Option<Vec<String>> {
    let count = pipeline.seq.len();
    let anchors = pipeline
        .seq
        .iter()
        .map(|stage| {
            let span = stage.location()?;
            anchor_tokens(tokens, &span)
        })
        .collect::<Option<Vec<_>>>()?;
    for stage in &pipeline.seq {
        let span = stage.location()?;
        if !stage_matches_source(tokens, &span) {
            return None;
        }
    }
    let mut separators = Vec::with_capacity(count.saturating_sub(1));
    for index in 0..count.saturating_sub(1) {
        let from = anchors[index].1 + 1;
        let to = anchors[index + 1].0;
        let pipe = (from..to).rev().find(|&idx| is_pipe_operator(&tokens[idx]));
        separators.push(pipe?);
    }

    let mut commands = Vec::with_capacity(count);
    for (index, stage) in pipeline.seq.iter().enumerate() {
        let mut start = if index == 0 {
            let mut start = anchors[index].0;
            while start > 0 && !is_boundary(&tokens[start - 1]) {
                start -= 1;
            }
            start
        } else {
            separators[index - 1] + 1
        };
        while start < anchors[index].0 && is_newline_operator(&tokens[start]) {
            start += 1;
        }
        let mut end = if index + 1 < count {
            separators[index].saturating_sub(1)
        } else {
            let mut end = anchors[index].1;
            while end + 1 < tokens.len() && !is_boundary(&tokens[end + 1]) {
                end += 1;
            }
            end
        };
        while end > start && is_newline_operator(&tokens[end]) {
            end -= 1;
        }
        if command_has_heredoc(stage) {
            let start_offset = tokens.get(start)?.location().start.byte_offset;
            let end_offset = if index + 1 < count {
                tokens
                    .get(separators[index])?
                    .location()
                    .start
                    .byte_offset
            } else {
                heredoc_boundary_offset(tokens, start_offset, source.len())
            };
            commands.push(source.get(start_offset..end_offset).map(str::to_owned)?);
            continue;
        }
        if !stage_words_match(stage, &tokens[start..=end]) {
            if stage_span_matches_printer(stage, source) {
                commands.push(stage.to_string());
                continue;
            }
            return None;
        }
        commands.push(slice_tokens(source, tokens, start, end)?);
    }
    Some(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::{Builtin, ContentOptions, ContentType, Invocation, ParseArgs, Registration, UsageError};
    use crate::commands::ExecutionContext;
    use crate::extensions::DefaultShellExtensions;
    use crate::{ExecutionResult, ProfileLoadBehavior, RcLoadBehavior, Shell, SourceInfo};
    use std::future::Future;
    use std::time::Duration;

    struct SourceBuiltin {
        args: Vec<String>,
    }

    impl ParseArgs for SourceBuiltin {
        fn content(
            _name: &str,
            _content_type: ContentType,
            _options: &ContentOptions,
        ) -> Result<String, crate::error::Error> {
            Ok(String::new())
        }

        fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
            let args: Vec<String> = invocation
                .args()
                .iter()
                .map(ToString::to_string)
                .collect();
            if args.is_empty() {
                return Err(UsageError::new("source: missing path"));
            }
            Ok(Self { args })
        }
    }

    impl Builtin<DefaultShellExtensions> for SourceBuiltin {
        type Error = crate::error::Error;

        fn execute(
            self,
            context: ExecutionContext<'_, DefaultShellExtensions>,
        ) -> impl Future<Output = Result<ExecutionResult, Self::Error>> + Send {
            async move {
                let path = self.args[0].clone();
                let args = self.args.into_iter().skip(1);
                context
                    .shell
                    .source_script(path, args, &context.params)
                    .await
            }
        }
    }

    struct EvalBuiltin {
        args: Vec<String>,
    }

    impl ParseArgs for EvalBuiltin {
        fn content(
            _name: &str,
            _content_type: ContentType,
            _options: &ContentOptions,
        ) -> Result<String, crate::error::Error> {
            Ok(String::new())
        }

        fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
            let args: Vec<String> = invocation
                .args()
                .iter()
                .map(ToString::to_string)
                .collect();
            Ok(Self { args })
        }
    }

    impl Builtin<DefaultShellExtensions> for EvalBuiltin {
        type Error = crate::error::Error;

        fn execute(
            self,
            context: ExecutionContext<'_, DefaultShellExtensions>,
        ) -> impl Future<Output = Result<ExecutionResult, Self::Error>> + Send {
            async move {
                let script = self.args.join(" ");
                let source_info = context.shell.call_stack().current_pos_as_source_info();
                context
                    .shell
                    .run_string(script, &source_info, &context.params)
                    .await
            }
        }
    }

    async fn new_shell() -> Result<Shell, crate::error::Error> {
        Shell::builder()
            .profile(ProfileLoadBehavior::Skip)
            .rc(RcLoadBehavior::Skip)
            .builtin("source", Registration::of::<SourceBuiltin>())
            .builtin("eval", Registration::of::<EvalBuiltin>())
            .build()
            .await
    }

    #[tokio::test]
    async fn records_pipeline_source_outputs_and_stops_on_stop_recording()
    -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");

        let _ = shell.run_string("echo before", &info, &params).await?;
        let source = r"printf 'a\nb\n' 2>&1 | grep b";
        shell.start_recording(source);
        let _ = shell.run_string(source, &info, &params).await?;
        shell.stop_recording();
        let _ = shell.run_string("echo after", &info, &params).await?;

        assert!(!shell.is_recording());
        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 1);
        let pipeline = &recorded[0];
        assert_eq!(pipeline.stages.len(), 2);
        assert_eq!(pipeline.stages[0].cmd, r"printf 'a\nb\n' 2>&1");
        assert_eq!(pipeline.stages[1].cmd, "grep b");
        assert_eq!(pipeline.stages[0].out.as_deref(), Some("a\nb\n"));
        assert!(!pipeline.stages[0].cut);
        assert_eq!(pipeline.stages[1].out, None);
        assert_eq!(pipeline.stages[1].exit, Some(0));
        assert!(shell.take_recorded_pipelines().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn captures_last_8kb_and_marks_cut() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "head -c 9000 /dev/zero | wc -c";
        shell.start_recording(source);
        let _ = shell.run_string(source, &info, &params).await?;

        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 1);
        let stage = &recorded[0].stages[0];
        assert!(stage.cut);
        assert_eq!(stage.out.as_ref().map(String::len), Some(TEE_CAPTURE_BYTES));
        assert!(stage
            .out
            .as_deref()
            .is_some_and(|out| out.bytes().all(|b| b == 0)));
        Ok(())
    }

    #[tokio::test]
    async fn broken_pipe_does_not_hang() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "yes | head -1";
        shell.start_recording(source);
        let run = shell.run_string(source, &info, &params);
        let result = tokio::time::timeout(Duration::from_secs(5), run).await;
        assert!(result.is_ok(), "pipeline hung");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }

        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].stages[1].exit, Some(0));
        assert_eq!(recorded[0].stages[0].exit, Some(141));
        Ok(())
    }

    #[tokio::test]
    async fn nested_pipelines_are_not_recorded() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let dir = std::env::temp_dir().join(format!("xade-brush-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let file = dir.join("sourced.sh");
        std::fs::write(&file, "echo sourced | cat\n")?;
        let sourced = file.display().to_string();

        let source = format!(
            "fn() {{ echo in-fn | cat; }}; fn; source {sourced}; echo unsuffixed | cat; eval 'echo in-eval | cat'; echo $(echo in-sub | cat)"
        );
        shell.start_recording(source.as_str());
        let _ = shell.run_string(source.as_str(), &info, &params).await?;
        let recorded = shell.take_recorded_pipelines();
        let all_cmds: Vec<&str> = recorded
            .iter()
            .flat_map(|pipeline| pipeline.stages.iter().map(|stage| stage.cmd.as_str()))
            .collect();
        assert!(
            all_cmds.iter().any(|cmd| *cmd == "echo $(echo in-sub | cat)"),
            "top-level pipeline missing: {all_cmds:?}"
        );
        assert!(!all_cmds.iter().any(|cmd| *cmd == "echo in-fn"), "{all_cmds:?}");
        assert!(
            !all_cmds.iter().any(|cmd| *cmd == "echo sourced"),
            "{all_cmds:?}"
        );
        assert!(!all_cmds.iter().any(|cmd| *cmd == "echo in-eval"), "{all_cmds:?}");
        assert!(
            !all_cmds.iter().any(|cmd| *cmd == "echo in-sub"),
            "{all_cmds:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn heredoc_stage_text_does_not_swallow_the_pipeline() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "cat <<X | cat\nhello\nX\n";
        shell.start_recording(source);
        let run = shell.run_string(source, &info, &params);
        let result = tokio::time::timeout(Duration::from_secs(5), run).await;
        assert!(result.is_ok(), "heredoc pipeline hung");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }
        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].stages.len(), 2);
        let first = &recorded[0].stages[0].cmd;
        assert!(first.contains("cat"), "{first:?}");
        assert!(first.contains("<<X"), "{first:?}");
        assert!(!first.contains("hello"), "{first:?}");
        assert!(!first.contains("| cat"), "{first:?}");
        assert_eq!(recorded[0].stages[1].cmd, "cat");
        Ok(())
    }

    #[tokio::test]
    async fn array_assignment_statements_are_recorded() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "a=(1 2 3); echo ok";
        shell.start_recording(source);
        let _ = shell.run_string(source, &info, &params).await?;
        let recorded = shell.take_recorded_pipelines();
        let commands: Vec<&str> = recorded
            .iter()
            .flat_map(|pipeline| pipeline.stages.iter().map(|stage| stage.cmd.as_str()))
            .collect();
        assert!(commands.contains(&"a=(1 2 3)"), "{commands:?}");
        assert!(commands.contains(&"echo ok"), "{commands:?}");
        Ok(())
    }

    #[tokio::test]
    async fn final_heredoc_stage_stops_before_semicolon() -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "cat <<X >/dev/null; sh -c \"exit 101\"\nbody\nX\n";
        shell.start_recording(source);
        let run = shell.run_string(source, &info, &params);
        let result = tokio::time::timeout(Duration::from_secs(5), run).await;
        assert!(result.is_ok(), "heredoc pipeline hung");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }
        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 2);
        let first = &recorded[0].stages[0].cmd;
        assert!(first.contains("cat <<X"), "{first:?}");
        assert!(!first.contains("sh -c"), "{first:?}");
        assert!(!first.contains("exit 101"), "{first:?}");
        let second = &recorded[1].stages[0];
        assert!(second.cmd.contains("sh -c"), "{:?}", second.cmd);
        assert_eq!(second.exit, Some(101));
        Ok(())
    }

    #[tokio::test]
    async fn grandchild_background_holder_keeps_partial_output_with_cut()
    -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");
        let source = "sh -c 'echo FAILED; sleep 1 & exit 1' | head -1";
        shell.start_recording(source);
        let run = shell.run_string(source, &info, &params);
        let result = tokio::time::timeout(Duration::from_millis(700), run).await;
        assert!(result.is_ok(), "pipeline waited on the background holder");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }
        let recorded = shell.take_recorded_pipelines();
        assert_eq!(recorded.len(), 1);
        let stage = &recorded[0].stages[0];
        assert_eq!(stage.exit, Some(1));
        assert_eq!(stage.out.as_deref(), Some("FAILED\n"));
        assert!(stage.cut);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn source_fifo_and_dev_stdin_work_with_recording_off()
    -> Result<(), crate::error::Error> {
        let mut shell = new_shell().await?;
        let params = shell.default_exec_params();
        let info = SourceInfo::from("xade-test");

        let dir = std::env::temp_dir().join(format!("xade-brush-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let fifo = dir.join("fifo");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status()?;
        assert!(status.success());
        let writer_fifo = fifo.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            if let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&writer_fifo) {
                let _ = file.write_all(b"echo fifo-ok\n");
            }
        });
        let fifo_script = format!("source {}", fifo.display());
        let run = shell.run_string(&fifo_script, &info, &params);
        let result = tokio::time::timeout(Duration::from_secs(3), run).await;
        assert!(result.is_ok(), "source from FIFO hung");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }
        drop(writer);

        let run = shell.run_string(r#"source /dev/stdin <<< "echo stdin-ok""#, &info, &params);
        let result = tokio::time::timeout(Duration::from_secs(3), run).await;
        assert!(result.is_ok(), "source /dev/stdin hung");
        if let Ok(run_result) = result {
            let _ = run_result?;
        }
        let _ = shell;
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
