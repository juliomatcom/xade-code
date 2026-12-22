//! Directive parsing, `naga` validation and harness generation for user WGSL shaders.

use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{Handle, ScalarKind, TypeInner, VectorSize};

use crate::protocol::{MAX_SHADER_BYTES, MAX_SLIDERS, MAX_STATE_DIM};

pub const DEFAULT_STATE_WIDTH: u32 = 256;
pub const DEFAULT_STATE_HEIGHT: u32 = 256;
pub const UNIFORM_BYTES: usize = 48;

pub(crate) const UNIFORM_TIME_OFFSET: usize = 0;
pub(crate) const UNIFORM_DT_OFFSET: usize = 4;
pub(crate) const UNIFORM_FRAME_OFFSET: usize = 8;
pub(crate) const UNIFORM_MOUSE_DOWN_OFFSET: usize = 12;
pub(crate) const UNIFORM_SIZE_OFFSET: usize = 16;
pub(crate) const UNIFORM_STATE_SIZE_OFFSET: usize = 24;
pub(crate) const UNIFORM_MOUSE_OFFSET: usize = 32;
pub(crate) const UNIFORM_MOUSE_CELL_OFFSET: usize = 40;

const ALLOWED_RESOURCE_GLOBALS: [&str; 3] = ["u", "params", "_xade_prev_tex"];
const MISSING_BRACE_HINT: &str = "unexpected end of shader, check for a missing `}`";

const SIMULATE_ENTRY_WGSL: &str = r#"
@fragment
fn _xade_fs_simulate(@builtin(position) pos: vec4f) -> @location(0) vec4u {
    return bitcast<vec4u>(simulate(vec2i(pos.xy)));
}
"#;

const IMAGE_ENTRY_WGSL: &str = r#"
@fragment
fn _xade_fs_image(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return image(pos.xy);
}
"#;

#[derive(Debug, thiserror::Error)]
pub enum ShaderError {
    #[error("shader source is {size} bytes; maximum is {max}")]
    TooLarge { size: usize, max: usize },
    #[error("line {line}: {message}")]
    Directive { line: usize, message: String },
    #[error("line {line}: {message}")]
    Rejected { line: usize, message: String },
    #[error("line {line}: {message}")]
    Function { line: usize, message: String },
    #[error("missing required shader function `fn image(pixel: vec2f) -> vec4f`")]
    MissingImage,
    #[error("{0}")]
    Wgsl(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slider {
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShaderProgram {
    pub wgsl: String,
    pub state_width: u32,
    pub state_height: u32,
    pub has_simulate: bool,
    pub sliders: Vec<Slider>,
}

impl ShaderProgram {
    pub fn slider_count(&self) -> u8 {
        self.sliders.len() as u8
    }

    pub fn init_shader(&self) -> crate::protocol::InitShader {
        crate::protocol::InitShader {
            wgsl: self.wgsl.clone(),
            state_width: self.state_width,
            state_height: self.state_height,
            has_simulate: self.has_simulate,
            slider_count: self.slider_count(),
        }
    }
}

/// Parses directives, validates the combined shader and generates the WGSL harness.
pub fn prepare_shader(source: &str) -> Result<ShaderProgram, ShaderError> {
    if source.len() > MAX_SHADER_BYTES {
        return Err(ShaderError::TooLarge {
            size: source.len(),
            max: MAX_SHADER_BYTES,
        });
    }

    let lexed = lex_source(source)?;
    let (state_width, state_height, sliders) = parse_directives(&lexed.comments)?;
    check_reserved_declarations(&lexed.tokens)?;
    let user_lines = source.lines().count();

    let prelude = generate_harness_prelude(&sliders);
    let mut probe = String::with_capacity(source.len() + 1 + prelude.len() + 512);
    probe.push_str(source);
    if !source.ends_with('\n') {
        probe.push('\n');
    }
    probe.push_str(&prelude);

    let module = naga::front::wgsl::parse_str(&probe)
        .map_err(|err| ShaderError::Wgsl(render_parse_error(&err, &probe, source, user_lines)))?;
    let has_simulate = inspect_module(&module, &lexed.tokens, &["_xade_vs"])?;

    let mut combined = probe;
    if has_simulate {
        combined.push_str(SIMULATE_ENTRY_WGSL);
    }
    combined.push_str(IMAGE_ENTRY_WGSL);

    let module = naga::front::wgsl::parse_str(&combined).map_err(|err| {
        ShaderError::Wgsl(render_parse_error(&err, &combined, source, user_lines))
    })?;
    let allowed_entries: &[&str] = if has_simulate {
        &["_xade_vs", "_xade_fs_simulate", "_xade_fs_image"]
    } else {
        &["_xade_vs", "_xade_fs_image"]
    };
    let final_has_simulate = inspect_module(&module, &lexed.tokens, allowed_entries)?;
    if final_has_simulate != has_simulate {
        return Err(ShaderError::Wgsl(
            "internal harness mismatch for simulate".to_owned(),
        ));
    }

    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::empty());
    validator.validate(&module).map_err(|err| {
        ShaderError::Wgsl(render_validation_error(&err, &combined, source, user_lines))
    })?;

    Ok(ShaderProgram {
        wgsl: combined,
        state_width,
        state_height,
        has_simulate,
        sliders,
    })
}

pub(crate) fn params_buffer_size(slider_count: usize) -> usize {
    if slider_count == 0 {
        16
    } else {
        (slider_count * 4).div_ceil(16) * 16
    }
}

fn inspect_module(
    module: &naga::Module,
    tokens: &[Token],
    allowed_entries: &[&str],
) -> Result<bool, ShaderError> {
    if !module.overrides.is_empty() {
        return Err(ShaderError::Rejected {
            line: find_ident_line(tokens, "override").unwrap_or(1),
            message: "`override` declarations are not allowed".to_owned(),
        });
    }
    let mut seen_entries = 0usize;
    for entry_point in &module.entry_points {
        if !allowed_entries.contains(&entry_point.name.as_str()) {
            return Err(ShaderError::Rejected {
                line: find_fn_line(tokens, &entry_point.name).unwrap_or(1),
                message: format!(
                    "user-defined entry point `{}` is not allowed",
                    entry_point.name
                ),
            });
        }
        seen_entries += 1;
    }
    if seen_entries != allowed_entries.len() {
        return Err(ShaderError::Wgsl(
            "internal harness entry point mismatch".to_owned(),
        ));
    }
    let mut seen_globals = 0usize;
    for (_, global) in module.global_variables.iter() {
        let is_resource = global.binding.is_some() || global.space != naga::AddressSpace::Private;
        if !is_resource {
            continue;
        }
        let name = global.name.as_deref();
        let allowed = name.is_some_and(|name| ALLOWED_RESOURCE_GLOBALS.contains(&name));
        if !allowed {
            let line = name
                .and_then(|name| find_ident_line(tokens, name))
                .or_else(|| find_attr_line(tokens, "binding"))
                .or_else(|| find_attr_line(tokens, "group"))
                .unwrap_or(1);
            return Err(ShaderError::Rejected {
                line,
                message: "user-defined resource globals are not allowed".to_owned(),
            });
        }
        seen_globals += 1;
    }
    if seen_globals != ALLOWED_RESOURCE_GLOBALS.len() {
        return Err(ShaderError::Wgsl(
            "internal harness resource globals mismatch".to_owned(),
        ));
    }

    let image = find_function(module, "image").ok_or(ShaderError::MissingImage)?;
    if !signature_matches(module, image, VecKind::Vec2f, VecKind::Vec4f) {
        return Err(ShaderError::Function {
            line: find_fn_line(tokens, "image").unwrap_or(1),
            message: "`image` must have signature `fn image(pixel: vec2f) -> vec4f`".to_owned(),
        });
    }
    if let Some(simulate) = find_function(module, "simulate") {
        if !signature_matches(module, simulate, VecKind::Vec2i, VecKind::Vec4f) {
            return Err(ShaderError::Function {
                line: find_fn_line(tokens, "simulate").unwrap_or(1),
                message: "`simulate` must have signature `fn simulate(cell: vec2i) -> vec4f`"
                    .to_owned(),
            });
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

fn find_function<'a>(module: &'a naga::Module, name: &str) -> Option<&'a naga::Function> {
    module
        .functions
        .iter()
        .find_map(|(_, function)| (function.name.as_deref() == Some(name)).then_some(function))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VecKind {
    Vec2f,
    Vec2i,
    Vec4f,
}

fn signature_matches(
    module: &naga::Module,
    function: &naga::Function,
    param: VecKind,
    result: VecKind,
) -> bool {
    if function.arguments.len() != 1 {
        return false;
    }
    let Some(function_result) = &function.result else {
        return false;
    };
    vector_type_matches(module, function.arguments[0].ty, param)
        && vector_type_matches(module, function_result.ty, result)
}

fn vector_type_matches(module: &naga::Module, ty: Handle<naga::Type>, kind: VecKind) -> bool {
    let (size, scalar_kind) = match kind {
        VecKind::Vec2f => (VectorSize::Bi, ScalarKind::Float),
        VecKind::Vec2i => (VectorSize::Bi, ScalarKind::Sint),
        VecKind::Vec4f => (VectorSize::Quad, ScalarKind::Float),
    };
    matches!(
        &module.types[ty].inner,
        TypeInner::Vector { size: actual_size, scalar }
            if *actual_size == size && scalar.kind == scalar_kind && scalar.width == 4
    )
}

fn render_parse_error(
    error: &naga::front::wgsl::ParseError,
    combined: &str,
    user_source: &str,
    user_lines: usize,
) -> String {
    if let Some(location) = error.location(combined) {
        let end = (location.offset as usize).saturating_add(location.length as usize);
        if location.line_number as usize > user_lines || end > user_source.len() {
            return MISSING_BRACE_HINT.to_owned();
        }
        return error.emit_to_string(user_source);
    }
    error.message().to_owned()
}

fn render_validation_error(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    combined: &str,
    user_source: &str,
    user_lines: usize,
) -> String {
    if let Some((span, _)) = error.spans().next() {
        if span.is_defined() {
            let location = span.location(combined);
            let end = (location.offset as usize).saturating_add(location.length as usize);
            if location.line_number as usize > user_lines || end > user_source.len() {
                return MISSING_BRACE_HINT.to_owned();
            }
            return error.emit_to_string(user_source);
        }
    }
    error.to_string()
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Punct(char),
}

#[derive(Debug, Clone, PartialEq)]
struct Token {
    kind: TokenKind,
    line: usize,
}

struct Lexed {
    tokens: Vec<Token>,
    comments: Vec<(usize, String)>,
}

fn lex_source(source: &str) -> Result<Lexed, ShaderError> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut comments = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            let mut text = String::new();
            while i < chars.len() && chars[i] != '\n' {
                text.push(chars[i]);
                i += 1;
            }
            comments.push((line, text));
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let comment_line = line;
            i += 2;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                if chars[i] == '\n' {
                    line += 1;
                    i += 1;
                } else if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                return Err(ShaderError::Rejected {
                    line: comment_line,
                    message: "unclosed comment".to_owned(),
                });
            }
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line,
            });
            continue;
        }
        if ch.is_ascii_digit() {
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                i += 1;
            }
            continue;
        }
        tokens.push(Token {
            kind: TokenKind::Punct(ch),
            line,
        });
        i += 1;
    }

    Ok(Lexed { tokens, comments })
}

fn check_reserved_declarations(tokens: &[Token]) -> Result<(), ShaderError> {
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < tokens.len() {
        match &tokens[index].kind {
            TokenKind::Punct('{') => {
                depth += 1;
                index += 1;
            }
            TokenKind::Punct('}') => {
                depth = (depth - 1).max(0);
                index += 1;
            }
            TokenKind::Ident(word)
                if depth == 0
                    && matches!(
                        word.as_str(),
                        "fn" | "struct" | "alias" | "const" | "override" | "var"
                    ) =>
            {
                if let Some(name_index) = declaration_name_index(tokens, index, word) {
                    if let TokenKind::Ident(name) = &tokens[name_index].kind {
                        if is_reserved_module_name(name) {
                            return Err(ShaderError::Rejected {
                                line: tokens[name_index].line,
                                message: format!("`{name}` is reserved by Xade"),
                            });
                        }
                    }
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    Ok(())
}

fn declaration_name_index(tokens: &[Token], index: usize, keyword: &str) -> Option<usize> {
    let mut candidate = index + 1;
    if keyword == "var"
        && matches!(
            tokens.get(candidate).map(|token| &token.kind),
            Some(TokenKind::Punct('<'))
        )
    {
        let mut depth = 1i32;
        candidate += 1;
        while candidate < tokens.len() && depth > 0 {
            match tokens[candidate].kind {
                TokenKind::Punct('<') => depth += 1,
                TokenKind::Punct('>') => depth -= 1,
                _ => {}
            }
            candidate += 1;
        }
    }
    matches!(
        tokens.get(candidate).map(|token| &token.kind),
        Some(TokenKind::Ident(_))
    )
    .then_some(candidate)
}

fn is_reserved_module_name(name: &str) -> bool {
    matches!(name, "u" | "params" | "prev" | "state" | "sample_state") || name.starts_with("_xade")
}

fn find_fn_line(tokens: &[Token], name: &str) -> Option<usize> {
    tokens.windows(2).find_map(|pair| {
        (matches!(&pair[0].kind, TokenKind::Ident(word) if word == "fn")
            && matches!(&pair[1].kind, TokenKind::Ident(found) if found == name))
        .then_some(pair[0].line)
    })
}

fn find_ident_line(tokens: &[Token], name: &str) -> Option<usize> {
    tokens.iter().find_map(|token| {
        matches!(&token.kind, TokenKind::Ident(found) if found == name).then_some(token.line)
    })
}

fn find_attr_line(tokens: &[Token], attr: &str) -> Option<usize> {
    tokens.windows(2).find_map(|pair| {
        (matches!(pair[0].kind, TokenKind::Punct('@'))
            && matches!(&pair[1].kind, TokenKind::Ident(found) if found == attr))
        .then_some(pair[0].line)
    })
}

fn parse_directives(comments: &[(usize, String)]) -> Result<(u32, u32, Vec<Slider>), ShaderError> {
    let mut state: Option<(u32, u32)> = None;
    let mut sliders: Vec<Slider> = Vec::new();
    for (line, comment) in comments {
        let tokens: Vec<&str> = comment.split_whitespace().collect();
        let Some(first) = tokens.first().copied() else {
            continue;
        };
        if first == "@state" {
            if state.is_some() {
                return Err(directive_error(*line, "duplicate @state directive"));
            }
            if tokens.len() != 3 {
                return Err(directive_error(
                    *line,
                    "@state expects exactly two integers: @state <W> <H>",
                ));
            }
            let width = parse_state_dim(tokens[1], *line, "width")?;
            let height = parse_state_dim(tokens[2], *line, "height")?;
            state = Some((width, height));
        } else if first == "@slider" {
            if tokens.len() != 5 {
                return Err(directive_error(
                    *line,
                    "@slider expects: @slider <name> <min> <max> <default>",
                ));
            }
            if sliders.len() >= MAX_SLIDERS {
                return Err(directive_error(
                    *line,
                    format!("at most {MAX_SLIDERS} @slider directives are allowed"),
                ));
            }
            let name = tokens[1];
            if !valid_slider_name(name) {
                return Err(directive_error(
                    *line,
                    format!("'{name}' is not a valid slider identifier"),
                ));
            }
            if sliders.iter().any(|slider| slider.name == name) {
                return Err(directive_error(
                    *line,
                    format!("duplicate slider name '{name}'"),
                ));
            }
            let min = parse_f32(tokens[2], *line, "min")?;
            let max = parse_f32(tokens[3], *line, "max")?;
            let default = parse_f32(tokens[4], *line, "default")?;
            if min >= max {
                return Err(directive_error(
                    *line,
                    format!("slider '{name}' must have min < max"),
                ));
            }
            if default < min || default > max {
                return Err(directive_error(
                    *line,
                    format!("slider '{name}' default must be in [min, max]"),
                ));
            }
            sliders.push(Slider {
                name: name.to_owned(),
                min,
                max,
                default,
            });
        }
    }
    let (width, height) = state.unwrap_or((DEFAULT_STATE_WIDTH, DEFAULT_STATE_HEIGHT));
    Ok((width, height, sliders))
}

fn parse_state_dim(token: &str, line: usize, label: &str) -> Result<u32, ShaderError> {
    let value = token.parse::<u32>().map_err(|_| {
        directive_error(
            line,
            format!("@state {label} must be an integer, got '{token}'"),
        )
    })?;
    if !(1..=MAX_STATE_DIM).contains(&value) {
        return Err(directive_error(
            line,
            format!("@state {label} must be in 1..={MAX_STATE_DIM}, got {value}"),
        ));
    }
    Ok(value)
}

fn parse_f32(token: &str, line: usize, label: &str) -> Result<f32, ShaderError> {
    let value = token.parse::<f32>().map_err(|_| {
        directive_error(
            line,
            format!("slider {label} must be a number, got '{token}'"),
        )
    })?;
    if !value.is_finite() {
        return Err(directive_error(
            line,
            format!("slider {label} must be finite"),
        ));
    }
    Ok(value)
}

fn valid_slider_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return false;
    }
    if name.starts_with('_') || naga::keywords::wgsl::RESERVED.contains(&name) {
        return false;
    }
    true
}

fn directive_error(line: usize, message: impl Into<String>) -> ShaderError {
    ShaderError::Directive {
        line,
        message: message.into(),
    }
}

fn generate_harness_prelude(sliders: &[Slider]) -> String {
    let mut out = String::new();
    out.push_str(
        r#"
struct _XadeUniforms {
    time: f32,
    dt: f32,
    frame: u32,
    mouse_down: u32,
    size: vec2f,
    state_size: vec2f,
    mouse: vec2f,
    mouse_cell: vec2f,
};

"#,
    );
    if sliders.is_empty() {
        out.push_str(
            r#"struct _XadeParams {
    _xade_dummy: vec4f,
};
"#,
        );
    } else {
        out.push_str("struct _XadeParams {\n");
        for slider in sliders {
            out.push_str(&format!("    {}: f32,\n", slider.name));
        }
        let padding = (4 - sliders.len() % 4) % 4;
        for index in 0..padding {
            out.push_str(&format!("    _xade_pad{index}: f32,\n"));
        }
        out.push_str("};\n");
    }
    out.push_str(
        r#"
@group(0) @binding(0) var<uniform> u: _XadeUniforms;
@group(0) @binding(1) var<uniform> params: _XadeParams;
@group(0) @binding(2) var _xade_prev_tex: texture_2d<u32>;

fn prev(cell: vec2i) -> vec4f {
    let raw_dims = textureDimensions(_xade_prev_tex);
    let dims = vec2i(raw_dims);
    let max_cell = max(dims - vec2i(1), vec2i(0));
    let clamped = clamp(cell, vec2i(0), max_cell);
    return bitcast<vec4f>(textureLoad(_xade_prev_tex, clamped, 0));
}

fn state(cell: vec2i) -> vec4f {
    return prev(cell);
}

fn sample_state(uv: vec2f) -> vec4f {
    let raw_dims = textureDimensions(_xade_prev_tex);
    let dims = vec2i(raw_dims);
    let size = vec2f(raw_dims);
    let max_cell = max(dims - vec2i(1), vec2i(0));
    let q = uv * size - vec2f(0.5);
    let base = vec2i(floor(q));
    let f = fract(q);
    let c00 = clamp(base, vec2i(0), max_cell);
    let c10 = clamp(base + vec2i(1, 0), vec2i(0), max_cell);
    let c01 = clamp(base + vec2i(0, 1), vec2i(0), max_cell);
    let c11 = clamp(base + vec2i(1, 1), vec2i(0), max_cell);
    let s00 = bitcast<vec4f>(textureLoad(_xade_prev_tex, c00, 0));
    let s10 = bitcast<vec4f>(textureLoad(_xade_prev_tex, c10, 0));
    let s01 = bitcast<vec4f>(textureLoad(_xade_prev_tex, c01, 0));
    let s11 = bitcast<vec4f>(textureLoad(_xade_prev_tex, c11, 0));
    return mix(mix(s00, s10, f.x), mix(s01, s11, f.x), f.y);
}

@vertex
fn _xade_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}
"#,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic_image() -> &'static str {
        r#"
fn image(pixel: vec2f) -> vec4f {
    return vec4f(pixel / u.size, 0.0, 1.0);
}
"#
    }

    #[test]
    fn parses_defaults_and_directives() -> Result<(), Box<dyn std::error::Error>> {
        let source = format!(
            "// @state 64 32\n// @slider gain 0.0 2.0 0.5\n// @slider offset -1.0 1.0 0.25\n{}",
            basic_image()
        );
        let shader = prepare_shader(&source)?;
        assert_eq!(shader.state_width, 64);
        assert_eq!(shader.state_height, 32);
        assert!(!shader.has_simulate);
        assert_eq!(shader.sliders.len(), 2);
        assert_eq!(shader.sliders[0].name, "gain");
        assert_eq!(shader.sliders[1].default, 0.25);
        assert!(shader.wgsl.contains("gain: f32"));
        assert!(shader.wgsl.contains("_xade_pad0: f32"));
        assert!(shader.wgsl.contains("var<uniform> params: _XadeParams"));
        Ok(())
    }

    #[test]
    fn accepts_sixteen_sliders_with_16_byte_padding() -> Result<(), Box<dyn std::error::Error>> {
        let mut five = String::new();
        for index in 0..5 {
            five.push_str(&format!("// @slider s{index} 0.0 1.0 0.5\n"));
        }
        five.push_str(basic_image());
        let shader = prepare_shader(&five)?;
        assert_eq!(shader.sliders.len(), 5);
        assert!(shader.wgsl.contains("_xade_pad2: f32"));

        let mut sixteen = String::new();
        for index in 0..16 {
            sixteen.push_str(&format!("// @slider s{index} 0.0 1.0 0.5\n"));
        }
        sixteen.push_str(basic_image());
        let shader = prepare_shader(&sixteen)?;
        assert_eq!(shader.sliders.len(), 16);
        assert_eq!(params_buffer_size(16), 64);
        assert_eq!(params_buffer_size(0), 16);
        Ok(())
    }

    #[test]
    fn defaults_to_256_and_detects_simulate() -> Result<(), Box<dyn std::error::Error>> {
        let source = r#"
fn simulate(cell: vec2i) -> vec4f {
    return vec4f(0.0, 0.0, 0.0, 1.0);
}
fn image(pixel: vec2f) -> vec4f {
    return sample_state(pixel / u.size);
}
"#;
        let shader = prepare_shader(source)?;
        assert_eq!(shader.state_width, 256);
        assert_eq!(shader.state_height, 256);
        assert!(shader.has_simulate);
        assert!(shader.wgsl.contains("_xade_fs_simulate"));
        Ok(())
    }

    #[test]
    fn builtin_step_and_local_p_work_with_params() -> Result<(), Box<dyn std::error::Error>> {
        let without_simulate = r#"
// @slider gain 0.0 1.0 0.5
fn image(pixel: vec2f) -> vec4f {
    let p = pixel / u.size;
    let edge = step(0.25, p.x);
    return vec4f(edge, params.gain, 0.0, 1.0);
}
"#;
        let shader = prepare_shader(without_simulate)?;
        assert_eq!(shader.sliders.len(), 1);
        assert!(!shader.has_simulate);

        let with_simulate = r#"
// @slider gain 0.0 1.0 0.5
fn simulate(cell: vec2i) -> vec4f {
    return vec4f(step(0.5, f32(cell.x)), 0.0, 0.0, 1.0);
}
fn image(pixel: vec2f) -> vec4f {
    let p = pixel / u.size;
    let s = sample_state(p);
    return vec4f(step(0.25, p.x), params.gain, s.x, 1.0);
}
"#;
        let shader = prepare_shader(with_simulate)?;
        assert!(shader.has_simulate);
        assert!(shader.wgsl.contains("_xade_fs_simulate"));
        Ok(())
    }

    #[test]
    fn rejects_reserved_module_declarations_with_user_line() {
        let cases = [
            ("\nconst params = 1.0;\n", "params", 2usize),
            ("// note\n\nconst u = 1.0;\n", "u", 3usize),
            ("\nfn prev() -> f32 { return 1.0; }\n", "prev", 2usize),
            ("\nvar<private> state: f32;\n", "state", 2usize),
            ("\nconst sample_state = 1.0;\n", "sample_state", 2usize),
            ("\nalias _xadeFoo = f32;\n", "_xadeFoo", 2usize),
            ("\nstruct state { x: f32 }\n", "state", 2usize),
            ("\nvar<private> u: f32;\n", "u", 2usize),
            ("\nvar<private> params: f32;\n", "params", 2usize),
        ];
        for (declaration, name, line) in cases {
            let source = format!("{declaration}{}", basic_image());
            let text = prepare_shader(&source)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert_eq!(
                text,
                format!("line {line}: `{name}` is reserved by Xade"),
                "unexpected error for {declaration}"
            );
        }
    }

    #[test]
    fn allows_private_globals_other_constants_and_local_reserved_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let source = r#"
const PI: f32 = 3.14;
var<private> seed: f32;
fn image(pixel: vec2f) -> vec4f {
    let state = pixel / u.size;
    let params = state.x * PI + seed;
    return vec4f(params, state.y, 0.0, 1.0);
}
"#;
        let shader = prepare_shader(source)?;
        assert!(!shader.has_simulate);
        Ok(())
    }

    #[test]
    fn unclosed_block_comment_reports_its_line() {
        let source = "// ok\n/* unclosed\nfn image(pixel: vec2f) -> vec4f { return vec4f(0.0); }\n";
        let text = prepare_shader(source)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert_eq!(text, "line 2: unclosed comment");
    }

    #[test]
    fn rejects_bad_directives() {
        let cases = [
            ("// @state 0 256\n", "@state"),
            ("// @state 1025 256\n", "@state"),
            ("// @state 256\n", "@state"),
            ("// @state 256 256\n// @state 128 128\n", "duplicate @state"),
            ("// @slider 1bad 0 1 0.5\n", "identifier"),
            ("// @slider _bad 0 1 0.5\n", "identifier"),
            ("// @slider fn 0 1 0.5\n", "identifier"),
            ("// @slider target 0 1 0.5\n", "identifier"),
            ("// @slider bad 2 1 1\n", "min < max"),
            ("// @slider bad 0 1 2\n", "default"),
            ("// @slider bad 0 1 NaN\n", "finite"),
            (
                "// @slider bad 0 1 0.5\n// @slider bad 0 1 0.5\n",
                "duplicate",
            ),
        ];
        for (directive, needle) in cases {
            let source = format!("{directive}{}", basic_image());
            let err = prepare_shader(&source).err();
            assert!(err.is_some(), "expected error for {directive}");
            let text = err.map(|e| e.to_string()).unwrap_or_default();
            assert!(
                text.contains(needle),
                "expected '{needle}' in '{text}' for {directive}"
            );
            assert!(
                text.contains("line "),
                "expected directive line in '{text}'"
            );
        }
        let mut too_many = String::new();
        for index in 0..=MAX_SLIDERS {
            too_many.push_str(&format!("// @slider s{index} 0 1 0.5\n"));
        }
        too_many.push_str(basic_image());
        let err = prepare_shader(&too_many).err().map(|e| e.to_string());
        assert!(err.unwrap_or_default().contains("at most"));
    }

    #[test]
    fn rejects_entry_points_bindings_and_overrides() {
        let entry = format!("@fragment fn bad() {{}}\n{}", basic_image());
        let text = prepare_shader(&entry).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("entry point"));

        let binding = format!(
            "@group(0) @binding(0) var<uniform> bad: vec4f;\n{}",
            basic_image()
        );
        let text = prepare_shader(&binding).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("resource globals"));

        let override_decl = format!("override scale: f32 = 1.0;\n{}", basic_image());
        let text = prepare_shader(&override_decl).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("override"));
    }

    #[test]
    fn rejects_missing_or_wrong_signatures() {
        let missing = "fn helper() -> f32 { return 1.0; }";
        assert!(matches!(
            prepare_shader(missing),
            Err(ShaderError::MissingImage)
        ));
        let wrong_image = "fn image(pixel: vec2f) -> vec3f { return vec3f(0.0); }";
        let text = prepare_shader(wrong_image).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("signature"));
        let wrong_simulate = r#"
fn simulate(cell: vec2i) -> vec3f { return vec3f(0.0); }
fn image(pixel: vec2f) -> vec4f { return vec4f(0.0); }
"#;
        let text = prepare_shader(wrong_simulate).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("simulate"));
        let bad_simulate = r#"
fn simulate(cell: vec2f) -> vec4f { return vec4f(0.0); }
fn image(pixel: vec2f) -> vec4f { return vec4f(0.0); }
"#;
        let text = prepare_shader(bad_simulate).err().map(|e| e.to_string());
        assert!(text.unwrap_or_default().contains("simulate"));
    }

    #[test]
    fn naga_errors_preserve_user_line_numbers() {
        let source = "\n\nfn image(pixel: vec2f) -> vec4f {\n    return missing_identifier;\n}\n";
        let err = prepare_shader(source).err().map(|e| e.to_string());
        let text = err.unwrap_or_default();
        assert!(
            text.contains(":4:") || text.contains("4:12") || text.contains("line 4"),
            "expected user line 4 in error:\n{text}"
        );
    }

    #[test]
    fn missing_brace_is_clamped_to_user_source() {
        let source = "fn image(pixel: vec2f) -> vec4f {\n    return vec4f(0.0);\n";
        let err = prepare_shader(source).err().map(|e| e.to_string());
        let text = err.unwrap_or_default();
        assert_eq!(text, MISSING_BRACE_HINT);
        assert!(!text.contains("_xade"));
        assert!(!text.contains("_Xade"));
    }
}
