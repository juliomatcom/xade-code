//! GitHub Actions expression syntax: `${{ ... }}` templates and bare `if:` values.

use crate::{Finding, Pos};

const CONTEXTS: &[&str] = &[
    "github", "env", "vars", "job", "jobs", "steps", "runner", "secrets", "strategy", "matrix",
    "needs", "inputs",
];

const FUNCTIONS: &[&str] = &[
    "contains",
    "startswith",
    "endswith",
    "format",
    "join",
    "tojson",
    "fromjson",
    "hashfiles",
    "success",
    "always",
    "cancelled",
    "failure",
    "case",
];

const MAX_EXPRESSION_DEPTH: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Str,
    Number,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Comma,
    Star,
    Op(&'static str),
    End,
}

/// Validates one GitHub Actions expression (without `${{ }}`).
pub(crate) fn parse(input: &str) -> Result<(), String> {
    let tokens = tokenize(input)?;
    let mut parser = Parser {
        tokens,
        index: 0,
        depth: 0,
    };
    parser.parse_or()?;
    if !matches!(parser.peek(), Token::End) {
        return Err("unexpected token after expression".into());
    }
    Ok(())
}

/// Validates every `${{ ... }}` expression in a scalar value.
pub(crate) fn scan_template(text: &str, pos: Pos) -> Vec<Finding> {
    let bytes = text.as_bytes();
    let mut findings = Vec::new();
    let mut index = 0usize;
    while index + 2 < bytes.len() {
        if &bytes[index..index + 3] != b"${{" {
            index += 1;
            continue;
        }
        let start = index + 3;
        let mut cursor = start;
        let mut in_string = false;
        let mut end = None;
        while cursor < bytes.len() {
            let byte = bytes[cursor];
            if in_string {
                if byte == b'\'' {
                    if cursor + 1 < bytes.len() && bytes[cursor + 1] == b'\'' {
                        cursor += 2;
                        continue;
                    }
                    in_string = false;
                }
                cursor += 1;
            } else if byte == b'\'' {
                in_string = true;
                cursor += 1;
            } else if byte == b'}' && cursor + 1 < bytes.len() && bytes[cursor + 1] == b'}' {
                end = Some(cursor);
                break;
            } else {
                cursor += 1;
            }
        }
        let Some(end) = end else {
            findings.push(Finding::at(pos, "unclosed expression: missing '}}'"));
            return findings;
        };
        let inner = text[start..end].trim();
        if inner.is_empty() {
            findings.push(Finding::at(pos, "invalid expression: empty expression"));
        } else if let Err(error) = parse(inner) {
            findings.push(Finding::at(pos, format!("invalid expression: {error}")));
        }
        index = end + 2;
    }
    findings
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        match ch {
            '(' => {
                tokens.push(Token::LParen);
                index += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                index += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                index += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                index += 1;
            }
            '.' => {
                tokens.push(Token::Dot);
                index += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            '*' => {
                tokens.push(Token::Star);
                index += 1;
            }
            '\'' => {
                index += 1;
                let mut closed = false;
                while index < chars.len() {
                    if chars[index] == '\'' {
                        if index + 1 < chars.len() && chars[index + 1] == '\'' {
                            index += 2;
                            continue;
                        }
                        index += 1;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if !closed {
                    return Err("unterminated string literal".into());
                }
                tokens.push(Token::Str);
            }
            '"' => return Err("double-quoted strings are not allowed".into()),
            '=' => {
                if chars.get(index + 1) == Some(&'=') {
                    index += 2;
                    tokens.push(Token::Op("=="));
                } else {
                    return Err("unexpected '=' (did you mean '=='?)".into());
                }
            }
            '!' => {
                if chars.get(index + 1) == Some(&'=') {
                    index += 2;
                    tokens.push(Token::Op("!="));
                } else {
                    index += 1;
                    tokens.push(Token::Op("!"));
                }
            }
            '<' => {
                if chars.get(index + 1) == Some(&'=') {
                    index += 2;
                    tokens.push(Token::Op("<="));
                } else {
                    index += 1;
                    tokens.push(Token::Op("<"));
                }
            }
            '>' => {
                if chars.get(index + 1) == Some(&'=') {
                    index += 2;
                    tokens.push(Token::Op(">="));
                } else {
                    index += 1;
                    tokens.push(Token::Op(">"));
                }
            }
            '&' => {
                if chars.get(index + 1) == Some(&'&') {
                    index += 2;
                    tokens.push(Token::Op("&&"));
                } else {
                    return Err("unexpected '&' (did you mean '&&'?)".into());
                }
            }
            '|' => {
                if chars.get(index + 1) == Some(&'|') {
                    index += 2;
                    tokens.push(Token::Op("||"));
                } else {
                    return Err("unexpected '|' (did you mean '||'?)".into());
                }
            }
            '0'..='9' => scan_number(&chars, &mut index, &mut tokens),
            '-' if chars.get(index + 1).is_some_and(char::is_ascii_digit) => {
                scan_number(&chars, &mut index, &mut tokens)
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = index;
                index += 1;
                while index < chars.len()
                    && (chars[index].is_ascii_alphanumeric()
                        || chars[index] == '_'
                        || chars[index] == '-')
                {
                    index += 1;
                }
                tokens.push(Token::Ident(chars[start..index].iter().collect()));
            }
            other => return Err(format!("unexpected character '{other}'")),
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

fn scan_number(chars: &[char], index: &mut usize, tokens: &mut Vec<Token>) {
    if chars.get(*index) == Some(&'-') {
        *index += 1;
    }
    while *index < chars.len() && chars[*index].is_ascii_digit() {
        *index += 1;
    }
    if chars.get(*index) == Some(&'.') {
        *index += 1;
        while *index < chars.len() && chars[*index].is_ascii_digit() {
            *index += 1;
        }
    }
    if chars.get(*index).is_some_and(|c| *c == 'e' || *c == 'E') {
        *index += 1;
        if chars.get(*index).is_some_and(|c| *c == '+' || *c == '-') {
            *index += 1;
        }
        while *index < chars.len() && chars[*index].is_ascii_digit() {
            *index += 1;
        }
    }
    tokens.push(Token::Number);
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn parse_nested(&mut self) -> Result<(), String> {
        if self.depth >= MAX_EXPRESSION_DEPTH {
            return Err("expression nested too deeply".into());
        }
        self.depth += 1;
        let result = self.parse_expr();
        self.depth -= 1;
        result
    }

    fn peek(&self) -> Token {
        self.tokens.get(self.index).cloned().unwrap_or(Token::End)
    }

    fn bump(&mut self) -> Token {
        let token = self.peek();
        if self.index < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn parse_expr(&mut self) -> Result<(), String> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<(), String> {
        self.parse_and()?;
        while self.peek() == Token::Op("||") {
            self.bump();
            self.parse_and()?;
        }
        Ok(())
    }

    fn parse_and(&mut self) -> Result<(), String> {
        self.parse_equality()?;
        while self.peek() == Token::Op("&&") {
            self.bump();
            self.parse_equality()?;
        }
        Ok(())
    }

    fn parse_equality(&mut self) -> Result<(), String> {
        self.parse_relational()?;
        while matches!(self.peek(), Token::Op("==") | Token::Op("!=")) {
            self.bump();
            self.parse_relational()?;
        }
        Ok(())
    }

    fn parse_relational(&mut self) -> Result<(), String> {
        self.parse_unary()?;
        while matches!(
            self.peek(),
            Token::Op("<") | Token::Op("<=") | Token::Op(">") | Token::Op(">=")
        ) {
            self.bump();
            self.parse_unary()?;
        }
        Ok(())
    }

    fn parse_unary(&mut self) -> Result<(), String> {
        let mut count = 0usize;
        while self.peek() == Token::Op("!") {
            self.bump();
            count += 1;
            if count > MAX_EXPRESSION_DEPTH {
                return Err("expression nested too deeply".into());
            }
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<(), String> {
        self.parse_primary()?;
        loop {
            match self.peek() {
                Token::Dot => {
                    self.bump();
                    match self.bump() {
                        Token::Ident(_) | Token::Star => {}
                        _ => return Err("expected property name after '.'".into()),
                    }
                }
                Token::LBracket => {
                    self.bump();
                    self.parse_nested()?;
                    match self.bump() {
                        Token::RBracket => {}
                        _ => return Err("expected ']'".into()),
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn parse_primary(&mut self) -> Result<(), String> {
        match self.bump() {
            Token::Str | Token::Number => Ok(()),
            Token::Ident(name) => {
                let lower = name.to_ascii_lowercase();
                if self.peek() == Token::LParen {
                    self.bump();
                    if !FUNCTIONS.contains(&lower.as_str()) {
                        return Err(format!("unknown function '{name}'"));
                    }
                    if self.peek() != Token::RParen {
                        loop {
                            self.parse_nested()?;
                            match self.peek() {
                                Token::Comma => {
                                    self.bump();
                                }
                                Token::RParen => break,
                                _ => {
                                    return Err("expected ',' or ')' in function arguments".into());
                                }
                            }
                        }
                    }
                    match self.bump() {
                        Token::RParen => Ok(()),
                        _ => Err("expected ')'".into()),
                    }
                } else if matches!(lower.as_str(), "true" | "false" | "null")
                    || CONTEXTS.contains(&lower.as_str())
                {
                    Ok(())
                } else {
                    Err(format!("unknown context '{name}'"))
                }
            }
            Token::LParen => {
                self.parse_nested()?;
                match self.bump() {
                    Token::RParen => Ok(()),
                    _ => Err("expected ')'".into()),
                }
            }
            Token::RParen => Err("unexpected ')'".into()),
            Token::LBracket => Err("unexpected '['".into()),
            Token::RBracket => Err("unexpected ']'".into()),
            Token::Dot => Err("unexpected '.'".into()),
            Token::Comma => Err("unexpected ','".into()),
            Token::Star => Err("unexpected '*'".into()),
            Token::Op(op) => Err(format!("unexpected operator '{op}'")),
            Token::End => Err("unexpected end of expression".into()),
        }
    }
}
