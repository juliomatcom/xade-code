//! TOML syntax checks.

use crate::{pos_at, Finding};

pub(crate) fn check(text: &str) -> Vec<Finding> {
    match toml::from_str::<toml::Value>(text) {
        Ok(_) => Vec::new(),
        Err(error) => {
            let pos = error
                .span()
                .map(|span| pos_at(text, span.start))
                .unwrap_or_else(|| pos_at(text, 0));
            vec![Finding::at(pos, error.message().to_string())]
        }
    }
}
