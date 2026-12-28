//! Input translation from egui events to CDP calls for live canvas tabs.

use egui::{Pos2, Rect, Vec2};
use serde_json::{json, Value};

use super::{SNAPSHOT_H, SNAPSHOT_W};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeySpec {
    pub(crate) key: &'static str,
    pub(crate) code: &'static str,
    pub(crate) windows_vk: u32,
    pub(crate) text: Option<&'static str>,
    /// Printable keys use `rawKeyDown` without `text`; characters arrive via `Input.insertText`.
    pub(crate) raw: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub(crate) fn cdp_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    pub(crate) fn mask(self) -> u32 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
        }
    }

    fn from_egui(button: egui::PointerButton) -> Option<Self> {
        match button {
            egui::PointerButton::Primary => Some(Self::Left),
            egui::PointerButton::Secondary => Some(Self::Right),
            egui::PointerButton::Middle => Some(Self::Middle),
            egui::PointerButton::Extra1 | egui::PointerButton::Extra2 => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LiveInput {
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseButton {
        x: f64,
        y: f64,
        button: MouseButton,
        pressed: bool,
        click_count: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    Text(String),
    Key {
        spec: KeySpec,
        pressed: bool,
        modifiers: u32,
    },
}

/// Maps a point in the card's picture rect into the fixed 800×500 canvas coordinates.
pub(crate) fn map_pointer(rect: Rect, pos: Pos2) -> (f64, f64) {
    let x = if rect.width() > 0.0 {
        ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y = if rect.height() > 0.0 {
        ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (
        f64::from(x * SNAPSHOT_W as f32),
        f64::from(y * SNAPSHOT_H as f32),
    )
}

fn modifiers_mask(modifiers: egui::Modifiers) -> u32 {
    let mut mask = 0;
    if modifiers.alt {
        mask |= 1;
    }
    if modifiers.ctrl {
        mask |= 2;
    }
    if modifiers.mac_cmd || (modifiers.command && !modifiers.ctrl) {
        mask |= 4;
    }
    if modifiers.shift {
        mask |= 8;
    }
    mask
}

fn spec(
    key: &'static str,
    code: &'static str,
    windows_vk: u32,
    text: Option<&'static str>,
) -> KeySpec {
    KeySpec {
        key,
        code,
        windows_vk,
        text,
        raw: false,
    }
}

fn printable(key: &'static str, code: &'static str, windows_vk: u32) -> KeySpec {
    KeySpec {
        key,
        code,
        windows_vk,
        text: None,
        raw: true,
    }
}

/// Letters, digits and punctuation: raw key events plus `insertText` for characters.
fn printable_spec(key: egui::Key) -> Option<KeySpec> {
    Some(match key {
        egui::Key::A => printable("a", "KeyA", 65),
        egui::Key::B => printable("b", "KeyB", 66),
        egui::Key::C => printable("c", "KeyC", 67),
        egui::Key::D => printable("d", "KeyD", 68),
        egui::Key::E => printable("e", "KeyE", 69),
        egui::Key::F => printable("f", "KeyF", 70),
        egui::Key::G => printable("g", "KeyG", 71),
        egui::Key::H => printable("h", "KeyH", 72),
        egui::Key::I => printable("i", "KeyI", 73),
        egui::Key::J => printable("j", "KeyJ", 74),
        egui::Key::K => printable("k", "KeyK", 75),
        egui::Key::L => printable("l", "KeyL", 76),
        egui::Key::M => printable("m", "KeyM", 77),
        egui::Key::N => printable("n", "KeyN", 78),
        egui::Key::O => printable("o", "KeyO", 79),
        egui::Key::P => printable("p", "KeyP", 80),
        egui::Key::Q => printable("q", "KeyQ", 81),
        egui::Key::R => printable("r", "KeyR", 82),
        egui::Key::S => printable("s", "KeyS", 83),
        egui::Key::T => printable("t", "KeyT", 84),
        egui::Key::U => printable("u", "KeyU", 85),
        egui::Key::V => printable("v", "KeyV", 86),
        egui::Key::W => printable("w", "KeyW", 87),
        egui::Key::X => printable("x", "KeyX", 88),
        egui::Key::Y => printable("y", "KeyY", 89),
        egui::Key::Z => printable("z", "KeyZ", 90),
        egui::Key::Num0 => printable("0", "Digit0", 48),
        egui::Key::Num1 => printable("1", "Digit1", 49),
        egui::Key::Num2 => printable("2", "Digit2", 50),
        egui::Key::Num3 => printable("3", "Digit3", 51),
        egui::Key::Num4 => printable("4", "Digit4", 52),
        egui::Key::Num5 => printable("5", "Digit5", 53),
        egui::Key::Num6 => printable("6", "Digit6", 54),
        egui::Key::Num7 => printable("7", "Digit7", 55),
        egui::Key::Num8 => printable("8", "Digit8", 56),
        egui::Key::Num9 => printable("9", "Digit9", 57),
        egui::Key::Space => printable(" ", "Space", 32),
        egui::Key::Colon => printable(":", "Semicolon", 186),
        egui::Key::Comma => printable(",", "Comma", 188),
        egui::Key::Backslash => printable("\\", "Backslash", 220),
        egui::Key::Slash => printable("/", "Slash", 191),
        egui::Key::Pipe => printable("|", "Backslash", 220),
        egui::Key::Questionmark => printable("?", "Slash", 191),
        egui::Key::Exclamationmark => printable("!", "Digit1", 49),
        egui::Key::OpenBracket => printable("[", "BracketLeft", 219),
        egui::Key::CloseBracket => printable("]", "BracketRight", 221),
        egui::Key::OpenCurlyBracket => printable("{", "BracketLeft", 219),
        egui::Key::CloseCurlyBracket => printable("}", "BracketRight", 221),
        egui::Key::Backtick => printable("`", "Backquote", 192),
        egui::Key::Minus => printable("-", "Minus", 189),
        egui::Key::Period => printable(".", "Period", 190),
        egui::Key::Plus => printable("+", "Equal", 187),
        egui::Key::Equals => printable("=", "Equal", 187),
        egui::Key::Semicolon => printable(";", "Semicolon", 186),
        egui::Key::Quote => printable("'", "Quote", 222),
        _ => return None,
    })
}

fn key_spec(key: egui::Key) -> Option<KeySpec> {
    Some(match key {
        egui::Key::ArrowLeft => spec("ArrowLeft", "ArrowLeft", 37, None),
        egui::Key::ArrowUp => spec("ArrowUp", "ArrowUp", 38, None),
        egui::Key::ArrowRight => spec("ArrowRight", "ArrowRight", 39, None),
        egui::Key::ArrowDown => spec("ArrowDown", "ArrowDown", 40, None),
        egui::Key::Enter => spec("Enter", "Enter", 13, Some("\r")),
        egui::Key::Tab => spec("Tab", "Tab", 9, None),
        egui::Key::Backspace => spec("Backspace", "Backspace", 8, None),
        egui::Key::Delete => spec("Delete", "Delete", 46, None),
        egui::Key::Escape => spec("Escape", "Escape", 27, None),
        egui::Key::Insert => spec("Insert", "Insert", 45, None),
        egui::Key::Home => spec("Home", "Home", 36, None),
        egui::Key::End => spec("End", "End", 35, None),
        egui::Key::PageUp => spec("PageUp", "PageUp", 33, None),
        egui::Key::PageDown => spec("PageDown", "PageDown", 34, None),
        egui::Key::F1 => spec("F1", "F1", 112, None),
        egui::Key::F2 => spec("F2", "F2", 113, None),
        egui::Key::F3 => spec("F3", "F3", 114, None),
        egui::Key::F4 => spec("F4", "F4", 115, None),
        egui::Key::F5 => spec("F5", "F5", 116, None),
        egui::Key::F6 => spec("F6", "F6", 117, None),
        egui::Key::F7 => spec("F7", "F7", 118, None),
        egui::Key::F8 => spec("F8", "F8", 119, None),
        egui::Key::F9 => spec("F9", "F9", 120, None),
        egui::Key::F10 => spec("F10", "F10", 121, None),
        egui::Key::F11 => spec("F11", "F11", 122, None),
        egui::Key::F12 => spec("F12", "F12", 123, None),
        egui::Key::ShiftLeft => spec("Shift", "ShiftLeft", 16, None),
        egui::Key::ShiftRight => spec("Shift", "ShiftRight", 16, None),
        egui::Key::ControlLeft => spec("Control", "ControlLeft", 17, None),
        egui::Key::ControlRight => spec("Control", "ControlRight", 17, None),
        egui::Key::AltLeft => spec("Alt", "AltLeft", 18, None),
        egui::Key::AltRight => spec("Alt", "AltRight", 18, None),
        egui::Key::SuperLeft => spec("Meta", "MetaLeft", 91, None),
        egui::Key::SuperRight => spec("Meta", "MetaRight", 92, None),
        _ => return None,
    })
}

fn wheel_delta(delta: Vec2, unit: egui::MouseWheelUnit) -> Vec2 {
    match unit {
        egui::MouseWheelUnit::Point => delta,
        egui::MouseWheelUnit::Line => delta * 40.0,
        egui::MouseWheelUnit::Page => delta * 400.0,
    }
}

/// Translates this frame's egui events into live-tab input while `focused`.
pub(crate) fn translate_events(
    events: &[egui::Event],
    rect: Rect,
    focused: bool,
    pointer: Option<Pos2>,
) -> Vec<LiveInput> {
    if !focused {
        return Vec::new();
    }
    let mut out = Vec::new();
    let pointer_inside = pointer.is_some_and(|pos| rect.contains(pos));
    for event in events {
        match event {
            egui::Event::PointerMoved(pos) => {
                if rect.contains(*pos) || pointer_inside {
                    let (x, y) = map_pointer(rect, *pos);
                    out.push(LiveInput::MouseMove { x, y });
                }
            }
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let Some(button) = MouseButton::from_egui(*button) else {
                    continue;
                };
                if *pressed && !rect.contains(*pos) {
                    continue;
                }
                let (x, y) = map_pointer(rect, *pos);
                out.push(LiveInput::MouseButton {
                    x,
                    y,
                    button,
                    pressed: *pressed,
                    click_count: 1,
                });
            }
            egui::Event::MouseWheel { unit, delta, .. } if pointer_inside => {
                let delta = wheel_delta(*delta, *unit);
                let (x, y) = pointer.map_or((0.0, 0.0), |pos| map_pointer(rect, pos));
                out.push(LiveInput::Wheel {
                    x,
                    y,
                    delta_x: f64::from(-delta.x),
                    delta_y: f64::from(-delta.y),
                });
            }
            egui::Event::Text(text) | egui::Event::Paste(text) if !text.is_empty() => {
                out.push(LiveInput::Text(text.clone()));
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) if !text.is_empty() => {
                out.push(LiveInput::Text(text.clone()));
            }
            egui::Event::Key {
                key,
                pressed,
                physical_key,
                modifiers,
                ..
            } => {
                if *key == egui::Key::Escape {
                    continue;
                }
                let key = if matches!(
                    key,
                    egui::Key::ShiftLeft
                        | egui::Key::ShiftRight
                        | egui::Key::ControlLeft
                        | egui::Key::ControlRight
                        | egui::Key::AltLeft
                        | egui::Key::AltRight
                ) {
                    physical_key.unwrap_or(*key)
                } else {
                    *key
                };
                if let Some(spec) = printable_spec(key).or_else(|| key_spec(key)) {
                    out.push(LiveInput::Key {
                        spec,
                        pressed: *pressed,
                        modifiers: modifiers_mask(*modifiers),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// The CDP method and parameters for one input event; `buttons` is the held-button mask.
pub(crate) fn cdp_input(event: &LiveInput, buttons: u32) -> Option<(&'static str, Value)> {
    match event {
        LiveInput::MouseMove { x, y } => Some((
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": buttons,
            }),
        )),
        LiveInput::MouseButton {
            x,
            y,
            button,
            pressed,
            click_count,
        } => Some((
            "Input.dispatchMouseEvent",
            json!({
                "type": if *pressed { "mousePressed" } else { "mouseReleased" },
                "x": x,
                "y": y,
                "button": button.cdp_name(),
                "buttons": buttons,
                "clickCount": click_count,
            }),
        )),
        LiveInput::Wheel {
            x,
            y,
            delta_x,
            delta_y,
        } => Some((
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": delta_x,
                "deltaY": delta_y,
            }),
        )),
        LiveInput::Text(text) => Some(("Input.insertText", json!({"text": text}))),
        LiveInput::Key {
            spec,
            pressed,
            modifiers,
        } => {
            let kind = if !*pressed {
                "keyUp"
            } else if spec.raw {
                "rawKeyDown"
            } else {
                "keyDown"
            };
            let mut params = json!({
                "type": kind,
                "key": spec.key,
                "code": spec.code,
                "windowsVirtualKeyCode": spec.windows_vk,
                "nativeVirtualKeyCode": spec.windows_vk,
                "modifiers": modifiers,
            });
            if *pressed && !spec.raw {
                if let Some(text) = spec.text {
                    params["text"] = Value::from(text);
                }
            }
            Some(("Input.dispatchKeyEvent", params))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn input_mapping_and_dispatch_use_insert_text_and_windows_virtual_keys() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(400.0, 250.0));
        assert_eq!(map_pointer(rect, egui::pos2(210.0, 145.0)), (400.0, 250.0));
        assert_eq!(map_pointer(rect, egui::pos2(0.0, 0.0)), (0.0, 0.0));
        assert_eq!(map_pointer(rect, egui::pos2(999.0, 999.0)), (800.0, 500.0));

        let pointer = Some(egui::pos2(210.0, 145.0));
        let events = vec![
            egui::Event::PointerMoved(egui::pos2(210.0, 145.0)),
            egui::Event::PointerButton {
                pos: egui::pos2(210.0, 145.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Text("é".into()),
            egui::Event::Ime(egui::ImeEvent::Commit("ü".into())),
            egui::Event::Paste("pasted".into()),
            key_event(egui::Key::ArrowLeft, true, egui::Modifiers::NONE),
            key_event(egui::Key::ArrowLeft, false, egui::Modifiers::NONE),
            key_event(egui::Key::Enter, true, egui::Modifiers::NONE),
            key_event(egui::Key::W, true, egui::Modifiers::NONE),
            key_event(egui::Key::W, false, egui::Modifiers::NONE),
            key_event(egui::Key::Space, true, egui::Modifiers::NONE),
            key_event(
                egui::Key::A,
                true,
                egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..egui::Modifiers::NONE
                },
            ),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 10.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let inputs = translate_events(&events, rect, true, pointer);
        assert_eq!(inputs[0], LiveInput::MouseMove { x: 400.0, y: 250.0 });
        assert!(matches!(
            &inputs[1],
            LiveInput::MouseButton {
                button: MouseButton::Left,
                pressed: true,
                ..
            }
        ));
        assert_eq!(inputs[2], LiveInput::Text("é".into()));
        assert_eq!(inputs[3], LiveInput::Text("ü".into()));
        assert_eq!(inputs[4], LiveInput::Text("pasted".into()));
        assert!(
            matches!(&inputs[5], LiveInput::Key { spec, pressed: true, .. } if spec.key == "ArrowLeft" && spec.windows_vk == 37)
        );
        assert!(
            matches!(&inputs[6], LiveInput::Key { spec, pressed: false, .. } if spec.windows_vk == 37)
        );
        assert!(
            matches!(&inputs[7], LiveInput::Key { spec, pressed: true, .. } if spec.text == Some("\r"))
        );
        assert!(
            matches!(&inputs[8], LiveInput::Key { spec, pressed: true, .. } if spec.key == "w" && spec.code == "KeyW" && spec.raw)
        );
        assert!(
            matches!(&inputs[9], LiveInput::Key { spec, pressed: false, .. } if spec.code == "KeyW")
        );
        assert!(
            matches!(&inputs[10], LiveInput::Key { spec, pressed: true, .. } if spec.key == " " && spec.code == "Space" && spec.windows_vk == 32 && spec.raw)
        );
        assert!(
            matches!(&inputs[11], LiveInput::Key { spec, pressed: true, modifiers: 2, .. } if spec.code == "KeyA" && spec.windows_vk == 65 && spec.raw)
        );
        assert!(matches!(&inputs[12], LiveInput::Wheel { delta_y, .. } if *delta_y == -10.0));
        assert!(translate_events(&events, rect, false, pointer).is_empty());

        let (method, params) = cdp_input(&LiveInput::Text("é".into()), 0).unwrap();
        assert_eq!(method, "Input.insertText");
        assert_eq!(params["text"], "é");
        let arrow = &inputs[5];
        let (method, params) = cdp_input(arrow, 0).unwrap();
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!(params["type"], "keyDown");
        assert_eq!(params["windowsVirtualKeyCode"], 37);
        assert!(params.get("text").is_none());
        let enter = &inputs[7];
        let (method, params) = cdp_input(enter, 0).unwrap();
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!(params["type"], "keyDown");
        assert_eq!(params["windowsVirtualKeyCode"], 13);
        assert_eq!(params["text"], "\r");
        let w_down = &inputs[8];
        let (method, params) = cdp_input(w_down, 0).unwrap();
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!(params["type"], "rawKeyDown");
        assert_eq!(params["key"], "w");
        assert_eq!(params["code"], "KeyW");
        assert_eq!(params["windowsVirtualKeyCode"], 87);
        assert!(params.get("text").is_none());
        let w_up = &inputs[9];
        let (method, params) = cdp_input(w_up, 0).unwrap();
        assert_eq!(method, "Input.dispatchKeyEvent");
        assert_eq!(params["type"], "keyUp");
        assert_eq!(params["code"], "KeyW");
        assert_eq!(params["windowsVirtualKeyCode"], 87);
        let space = &inputs[10];
        let (_, params) = cdp_input(space, 0).unwrap();
        assert_eq!(params["code"], "Space");
        assert_eq!(params["windowsVirtualKeyCode"], 32);
        let ctrl_a = &inputs[11];
        let (_, params) = cdp_input(ctrl_a, 0).unwrap();
        assert_eq!(params["type"], "rawKeyDown");
        assert_eq!(params["code"], "KeyA");
        assert_eq!(params["windowsVirtualKeyCode"], 65);
        assert_eq!(params["modifiers"], 2);
        let (method, params) = cdp_input(&inputs[1], 1).unwrap();
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!(params["type"], "mousePressed");
        assert_eq!(params["button"], "left");
        assert_eq!(params["clickCount"], 1);
        assert_eq!(params["x"], 400.0);
        assert_eq!(params["y"], 250.0);
    }

    #[test]
    fn digits_and_punctuation_use_physical_codes() {
        for (key, code, vk) in [
            (egui::Key::Num1, "Digit1", 49),
            (egui::Key::Comma, "Comma", 188),
            (egui::Key::Period, "Period", 190),
            (egui::Key::Slash, "Slash", 191),
            (egui::Key::Semicolon, "Semicolon", 186),
        ] {
            let spec = printable_spec(key).unwrap();
            assert_eq!(spec.code, code);
            assert_eq!(spec.windows_vk, vk);
            assert!(spec.raw);
            let (method, params) = cdp_input(
                &LiveInput::Key {
                    spec,
                    pressed: true,
                    modifiers: 0,
                },
                0,
            )
            .unwrap();
            assert_eq!(method, "Input.dispatchKeyEvent");
            assert_eq!(params["type"], "rawKeyDown");
            assert_eq!(params["code"], code);
            assert_eq!(params["windowsVirtualKeyCode"], vk);
            assert!(params.get("text").is_none());
        }
    }
}
