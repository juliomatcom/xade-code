//! The no-ghost-card case table shared by the chat and Team feed tests.

use std::path::PathBuf;

use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, Role, SessionId};

/// The check name every case reports; it must not be a substring of the UI's own labels.
pub(crate) const CHECK_NAME: &str = "protochk";
pub(crate) const CHECK_LABEL: &str = ": protochk";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Files {
    Code,
    Docs,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Report {
    Yes,
    None,
    Off,
    View,
    OnlyBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picture {
    None,
    Ready,
    Tiny,
    Loading,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    /// The latest code turn's full result card: picture, checks and files row.
    Full {
        picture: bool,
        checks: bool,
        off: bool,
    },
    /// A docs-only turn with a report: checks and files row, no shield.
    DocsRow,
    /// Just the changed files.
    FilesRow,
    /// Neither card nor loose chips.
    Nothing,
    /// Picture-only card, no checks row.
    PictureOnly,
    /// No card, chips stay in the message because the reply is only the checks block.
    ChipsOnly,
    /// An older reported code turn becomes a thin row while pictures return to its message.
    OlderReported,
    /// An older code turn without a report becomes a files row while pictures return to its message.
    OlderFiles,
}

pub(crate) struct Case {
    pub name: &'static str,
    pub files: Files,
    pub report: Report,
    pub picture: Picture,
    pub expect: Expect,
    /// Antigravity's `edit_file` payload, as a reopened session would have stored it.
    pub antigravity: bool,
    /// This case starts with an older code turn and ends with a newer one.
    pub older: bool,
    /// Its file is shared by another session; its card is opened for the screenshot.
    pub shared_file: bool,
}

pub(crate) const CASES: &[Case] = &[
    Case {
        name: "code-report-none",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::None,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-no-report-none",
        files: Files::Code,
        report: Report::None,
        picture: Picture::None,
        expect: Expect::Full {
            picture: false,
            checks: false,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-report-shared",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::None,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: true,
    },
    Case {
        name: "code-report-ready",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::Ready,
        expect: Expect::Full {
            picture: true,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-report-loading",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::Loading,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-report-failed",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::Failed,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-off-none",
        files: Files::Code,
        report: Report::Off,
        picture: Picture::None,
        expect: Expect::Full {
            picture: false,
            checks: false,
            off: true,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-off-ready",
        files: Files::Code,
        report: Report::Off,
        picture: Picture::Ready,
        expect: Expect::Full {
            picture: true,
            checks: false,
            off: true,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "docs-report-none",
        files: Files::Docs,
        report: Report::Yes,
        picture: Picture::None,
        expect: Expect::DocsRow,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "docs-no-report-none",
        files: Files::Docs,
        report: Report::None,
        picture: Picture::None,
        expect: Expect::FilesRow,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-report-none",
        files: Files::Unknown,
        report: Report::Yes,
        picture: Picture::None,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-report-ready",
        files: Files::Unknown,
        report: Report::Yes,
        picture: Picture::Ready,
        expect: Expect::PictureOnly,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-view-ready",
        files: Files::Unknown,
        report: Report::View,
        picture: Picture::Ready,
        expect: Expect::PictureOnly,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "code-report-tiny",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::Tiny,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-view-tiny",
        files: Files::Unknown,
        report: Report::View,
        picture: Picture::Tiny,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-view-loading",
        files: Files::Unknown,
        report: Report::View,
        picture: Picture::Loading,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-view-failed",
        files: Files::Unknown,
        report: Report::View,
        picture: Picture::Failed,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-only-block",
        files: Files::Unknown,
        report: Report::OnlyBlock,
        picture: Picture::None,
        expect: Expect::ChipsOnly,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-report-loading",
        files: Files::Unknown,
        report: Report::Yes,
        picture: Picture::Loading,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "unknown-report-failed",
        files: Files::Unknown,
        report: Report::Yes,
        picture: Picture::Failed,
        expect: Expect::Nothing,
        antigravity: false,
        older: false,
        shared_file: false,
    },
    Case {
        name: "older-report-picture",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::Ready,
        expect: Expect::OlderReported,
        antigravity: false,
        older: true,
        shared_file: false,
    },
    Case {
        name: "older-no-report-picture",
        files: Files::Code,
        report: Report::None,
        picture: Picture::Ready,
        expect: Expect::OlderFiles,
        antigravity: false,
        older: true,
        shared_file: false,
    },
    Case {
        name: "antigravity-reopened",
        files: Files::Code,
        report: Report::Yes,
        picture: Picture::None,
        expect: Expect::Full {
            picture: false,
            checks: true,
            off: false,
        },
        antigravity: true,
        older: false,
        shared_file: false,
    },
];

/// The valid and invalid image files every case can point at.
pub(crate) struct Pictures {
    dir: PathBuf,
    ready: PathBuf,
    tiny: PathBuf,
    failed: PathBuf,
}

fn fill(image: &mut image::RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 4]) {
    let (w, h) = (image.width(), image.height());
    let x0 = (w as f32 * x0) as u32;
    let y0 = (h as f32 * y0) as u32;
    let x1 = (w as f32 * x1) as u32;
    let y1 = (h as f32 * y1) as u32;
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            image.put_pixel(x, y, image::Rgba(color));
        }
    }
}

fn opaque_picture(width: u32, height: u32) -> image::RgbaImage {
    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([31, 41, 55, 255]));
    fill(&mut image, 0.0, 0.0, 1.0, 0.08, [249, 115, 22, 255]);
    fill(&mut image, 0.04, 0.14, 0.30, 0.48, [55, 65, 81, 255]);
    fill(&mut image, 0.35, 0.14, 0.64, 0.48, [55, 65, 81, 255]);
    fill(&mut image, 0.69, 0.14, 0.96, 0.48, [55, 65, 81, 255]);
    fill(&mut image, 0.06, 0.22, 0.26, 0.28, [248, 113, 62, 255]);
    fill(&mut image, 0.39, 0.22, 0.59, 0.28, [74, 222, 128, 255]);
    fill(&mut image, 0.73, 0.22, 0.91, 0.28, [125, 211, 252, 255]);
    for i in 0..6 {
        let x0 = 0.06 + i as f32 * 0.15;
        let top = 0.58 + (i as f32 * 0.11) % 0.22;
        fill(&mut image, x0, top, x0 + 0.10, 0.90, [219, 234, 254, 255]);
    }
    fill(&mut image, 0.0, 0.92, 1.0, 1.0, [17, 24, 39, 255]);
    image
}

impl Pictures {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("xade-card-cases-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ready = dir.join("ready.png");
        let tiny = dir.join("tiny.png");
        let failed = dir.join("failed.png");
        opaque_picture(1200, 700).save(&ready).unwrap();
        opaque_picture(160, 80).save(&tiny).unwrap();
        std::fs::write(&failed, b"not an image").unwrap();
        Self {
            dir,
            ready,
            tiny,
            failed,
        }
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn msg(
    role: Role,
    text: &str,
    tool: Option<(&str, &str)>,
    payload: Option<&str>,
    at: i64,
) -> Message {
    Message {
        id: Uuid::new_v4(),
        session_id: SessionId::new(),
        seq: 0,
        role,
        content_text: text.into(),
        thinking_text: None,
        tool_name: tool.map(|(name, _)| name.to_string()),
        tool_use_id: tool.map(|(_, id)| id.to_string()),
        tool_payload_json: payload.map(str::to_string),
        is_error: false,
        created_at: OffsetDateTime::now_utc() + time::Duration::seconds(at),
        provider_id: None,
        sender_handle: None,
    }
}

fn picture_markdown(picture: Picture, pictures: &Pictures) -> Option<String> {
    match picture {
        Picture::None => None,
        Picture::Ready | Picture::Loading => {
            Some(format!("![ready shot]({})", pictures.ready.display()))
        }
        Picture::Tiny => Some(format!("![tiny shot]({})", pictures.tiny.display())),
        Picture::Failed => Some(format!("![failed shot]({})", pictures.failed.display())),
    }
}

fn report_block(report: Report) -> Option<String> {
    match report {
        Report::Yes => Some(format!(
            "```checks\npass | {CHECK_NAME} | Table check | cargo test -p xade\n```"
        )),
        Report::Off => Some("```checks\noff\n```".into()),
        Report::View => Some("```checks\nview\n```".into()),
        Report::OnlyBlock => Some(format!(
            "```checks\npass | {CHECK_NAME} | Table check | cargo test -p xade\n```"
        )),
        Report::None => None,
    }
}

fn reply_text(report: Report, picture: Picture, pictures: &Pictures) -> String {
    let picture = picture_markdown(picture, pictures);
    let block = report_block(report);
    if report == Report::OnlyBlock {
        return block.unwrap_or_default();
    }
    let mut parts: Vec<&str> = vec!["done"];
    if let Some(p) = picture.as_deref() {
        parts.push(p);
    }
    if let Some(b) = block.as_deref() {
        parts.push(b);
    }
    parts.join("\n\n")
}

fn edit_messages(
    files: Files,
    report: Report,
    picture: Picture,
    pictures: &Pictures,
    antigravity: bool,
    call_id: &str,
    at: i64,
) -> Vec<Message> {
    let mut out = Vec::new();
    out.push(msg(Role::User, "go", None, None, at));
    match files {
        Files::Code | Files::Docs => {
            let path = if files == Files::Code {
                "/tmp/a.rs"
            } else {
                "/tmp/README.md"
            };
            let (input, result) = if antigravity {
                (
                    format!(r#"{{"Path":"{path}","Target":"a","Replacement":"b"}}"#),
                    format!(
                        r#"{{"content":[{{"type":"diff","path":"{path}","oldText":"a","newText":"b"}}]}}"#
                    ),
                )
            } else {
                (
                    format!(r#"{{"file_path":"{path}","old_string":"a","new_string":"b"}}"#),
                    "{}".into(),
                )
            };
            let tool = if antigravity { "edit_file" } else { "Edit" };
            out.push(msg(
                Role::ToolCall,
                "",
                Some((tool, call_id)),
                Some(&input),
                at + 1,
            ));
            out.push(msg(
                Role::ToolResult,
                "ok",
                Some((tool, call_id)),
                Some(&result),
                at + 2,
            ));
        }
        Files::Unknown => {}
    }
    out.push(msg(
        Role::Assistant,
        &reply_text(report, picture, pictures),
        None,
        None,
        at + 3,
    ));
    out
}

/// The transcript of one table case.
pub(crate) fn messages(case: &Case, pictures: &Pictures) -> Vec<Message> {
    if case.older {
        let mut out = edit_messages(
            case.files,
            case.report,
            case.picture,
            pictures,
            false,
            "e1",
            0,
        );
        out.extend(edit_messages(
            Files::Code,
            Report::None,
            Picture::None,
            pictures,
            false,
            "e2",
            10,
        ));
        out
    } else {
        edit_messages(
            case.files,
            case.report,
            case.picture,
            pictures,
            case.antigravity,
            "e1",
            0,
        )
    }
}

/// Gives the case a shared file owned by this session, as another session may also change it.
pub(crate) fn apply_shared(case: &Case, vm: &mut crate::app::SessionVm) {
    if !case.shared_file {
        return;
    }
    let Some(anchor) = vm
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .map(|m| m.id)
    else {
        return;
    };
    vm.turn_files.insert(
        anchor,
        crate::chat::turn_files::TurnChanges {
            files: vec![crate::chat::turn_files::TurnFile {
                path: "/tmp/a.rs".into(),
                added: 2,
                removed: 1,
                old: "a\n".into(),
                new: "b\nc\n".into(),
                owner: xade_runtime::write_ledger::Owner::Shared,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
}

/// Whether a case's media jobs must run before assertions.
pub(crate) fn loads_media(case: &Case) -> bool {
    matches!(
        case.picture,
        Picture::Ready | Picture::Tiny | Picture::Failed
    )
}

/// Saves a harness render cropped to its content, composited over the window background.
pub(crate) fn save_png<T>(h: &mut egui_kittest::Harness<'static, T>, path: &std::path::Path) {
    let image = h.render().expect("render screenshot");
    let (w, hgt) = (image.width(), image.height());
    let [r, g, b, _] = crate::settings::theme::bg_window().to_srgba_unmultiplied();
    let mut out = image::RgbaImage::from_pixel(w, hgt, image::Rgba([r, g, b, 255]));
    for (dst, src) in out.pixels_mut().zip(image.pixels()) {
        let alpha = src[3] as u32;
        if alpha == 0 {
            continue;
        }
        if alpha == 255 {
            *dst = *src;
            continue;
        }
        let inv = 255 - alpha;
        *dst = image::Rgba([
            ((src[0] as u32 * alpha + dst[0] as u32 * inv) / 255) as u8,
            ((src[1] as u32 * alpha + dst[1] as u32 * inv) / 255) as u8,
            ((src[2] as u32 * alpha + dst[2] as u32 * inv) / 255) as u8,
            255,
        ]);
    }
    let mut bottom = 0.0_f32;
    for clipped in &h.output().shapes {
        let rect = clipped.shape.visual_bounding_rect();
        if rect.is_positive() && rect.height() < hgt as f32 * 0.9 {
            bottom = bottom.max(rect.max.y);
        }
    }
    let crop_h = (bottom + 20.0).ceil().clamp(40.0, hgt as f32) as u32;
    let cropped = image::imageops::crop_imm(&out, 0, 0, w, crop_h).to_image();
    cropped.save(path).unwrap();
}
