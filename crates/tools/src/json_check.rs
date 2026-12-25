//! JSON and JSONC (comments and trailing commas) syntax checks.

use jsonc_parser::{parse_to_value, ParseOptions};

use crate::Finding;

pub(crate) fn check(text: &str, jsonc: bool) -> Vec<Finding> {
    if text.starts_with('\u{feff}') {
        return vec![Finding::new(1, 1, "file starts with a byte order mark")];
    }
    let mut options = strict_options();
    if jsonc {
        options.allow_comments = true;
        options.allow_trailing_commas = true;
    }
    match parse_to_value(text, &options) {
        Ok(Some(_)) => Vec::new(),
        Ok(None) => vec![Finding::new(1, 1, "expected a JSON value")],
        Err(error) => vec![Finding::new(
            error.line_display(),
            error.column_display(),
            error.kind().to_string(),
        )],
    }
}

fn strict_options() -> ParseOptions {
    ParseOptions {
        allow_comments: false,
        allow_loose_object_property_names: false,
        allow_trailing_commas: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    }
}
