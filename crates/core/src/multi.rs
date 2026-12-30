//! Multi-session domain types and deterministic member handle generation.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::ids::{MultiSessionId, ProviderId, TeamId, WorkspaceId};
use crate::model::{Delivery, Effort};
use crate::team::TeamStyle;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRole {
    pub handle: String,
    pub role: String,
}

impl MultiSession {
    /// The handle of the member with the Lead role, if any.
    pub fn leader(&self) -> Option<&str> {
        self.roles
            .iter()
            .find(|r| r.role.eq_ignore_ascii_case(crate::team::LEAD_ROLE))
            .map(|r| r.handle.as_str())
    }

    /// Whether members may message peers by name under Open discussion.
    pub fn open_discussion(&self) -> bool {
        self.style == Some(TeamStyle::OpenDiscussion)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiSession {
    pub id: MultiSessionId,
    pub workspace_id: WorkspaceId,
    pub title: String,
    pub preview_snippet: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    /// The saved team it was started from or saved as; one deleted since leaves it a one-off.
    #[serde(default)]
    pub team_id: Option<TeamId>,
    /// Hidden from default session listings while remaining searchable.
    #[serde(default)]
    pub archived: bool,
    /// Roles as they were when the chat was created; members without one are left out.
    #[serde(default)]
    pub roles: Vec<MemberRole>,
    /// Resolved style as it was when the chat was created.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::team::lenient_style"
    )]
    pub style: Option<TeamStyle>,
    /// Inline instructions typed for a one-off chat (not a saved team's file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_instructions: Option<String>,
}

/// One member requested when creating a multi-session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiMemberSpec {
    pub provider_id: ProviderId,
    pub model_id: String,
    pub effort: Effort,
    pub auto_mode: bool,
    /// The handle the user chose; blank keeps the generated one (`assign_named_handles`).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
}

/// Compact member descriptor shown on Home cards and headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiMemberBadge {
    pub provider_id: ProviderId,
    pub handle: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TeamMessageKind {
    /// Sent by the user; `target` is `None` for all members or `Some(handle)` for one.
    /// `delivery` is set when a member was mid-turn and the prompt was queued or steered in.
    User {
        target: Option<String>,
        #[serde(default)]
        delivery: Option<Delivery>,
    },
    /// Broadcast emitted by a team member.
    /// `targets` is empty for the whole team, else the canonical handles that received it.
    /// `delivery` is set when at least one recipient was mid-turn and was steered in.
    Broadcast {
        sender_handle: String,
        sender_provider: ProviderId,
        #[serde(default)]
        targets: Vec<String>,
        #[serde(default)]
        delivery: Option<Delivery>,
        /// Teammates the sender named when the message went to the Lead instead; empty otherwise.
        #[serde(default)]
        requested: Vec<String>,
    },
}

/// One entry in a multi-session's shared chronological Team feed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamMessage {
    pub id: Uuid,
    pub multi_session_id: MultiSessionId,
    pub seq: i64,
    pub kind: TeamMessageKind,
    pub content_text: String,
    pub created_at: OffsetDateTime,
}

const VENDOR_PREFIXES: &[&str] = &["claude", "gemini"];
const EFFORT_SUFFIXES: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Short lowercase slug derived from a model id (e.g. `claude-sonnet-4-6` -> `sonnet`,
/// `gemini-4-neon` -> `neon`, `gemini-3.8-flash` -> `flash`).
pub fn short_model_slug(model_id: &str) -> String {
    let lower = model_id.trim().to_ascii_lowercase();
    let mut parts: Vec<String> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    // If a known vendor token appears (even after dotted region/provider prefixes like
    // `us.anthropic.claude-sonnet-4-6`), drop everything up through that token.
    if let Some(pos) = parts
        .iter()
        .position(|p| VENDOR_PREFIXES.contains(&p.as_str()))
    {
        parts.drain(..=pos);
    }
    while parts
        .last()
        .is_some_and(|p| EFFORT_SUFFIXES.contains(&p.as_str()))
    {
        parts.pop();
    }
    let meaningful: Vec<String> = parts.into_iter().filter(|p| !is_version_token(p)).collect();
    if meaningful.is_empty() {
        let fallback: String = lower
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let trimmed = fallback.trim_matches('-');
        if trimmed.is_empty() {
            return "agent".to_string();
        }
        return collapse_dashes(trimmed);
    }
    // Keep at most the last 2 meaningful tokens so verbose ids like
    // `gemini-pro-orchestrator-neon` stay compact (`orchestrator-neon`).
    let start = meaningful.len().saturating_sub(2);
    meaningful[start..].join("-")
}

/// Longest handle a user may choose.
const MAX_HANDLE_LEN: usize = 24;

/// Hangul fillers: letters to Unicode, blank on screen, so they never make a name.
const BLANK_LETTERS: [char; 4] = ['\u{115F}', '\u{1160}', '\u{3164}', '\u{FFA0}'];

/// Whether `c` may be part of a handle: a visible letter or digit of any script, `-` or `_`.
pub fn is_handle_char(c: char) -> bool {
    (c.is_alphanumeric() && !BLANK_LETTERS.contains(&c)) || c == '_' || c == '-'
}

/// A user's chosen name as a handle: letters (any script), digits, `-` and `_` only (so `@name:` and
/// `<broadcast to="@name">` parse), whitespace as `-`, at most `MAX_HANDLE_LEN` characters.
/// `None` when nothing usable is left.
pub fn sanitize_handle(raw: &str) -> Option<String> {
    let mapped: String = raw
        .trim()
        .trim_start_matches(['@', '#'])
        .chars()
        .filter_map(|c| match c {
            c if c.is_whitespace() => Some('-'),
            c if is_handle_char(c) => Some(c),
            _ => None,
        })
        .collect();
    let collapsed = collapse_dashes(&mapped);
    let trimmed = collapsed.trim_matches('-');
    let cut: String = trimmed.chars().take(MAX_HANDLE_LEN).collect();
    let cut = cut.trim_end_matches('-');
    (!cut.is_empty()).then(|| cut.to_string())
}

/// The chosen names of `members`, already sanitized and made unique; returns the handles filled
/// so far and which members still need a generated slug.
fn assign_chosen_names<M: AsRef<str>, N: AsRef<str>>(
    members: &[(M, N)],
) -> (Vec<String>, Vec<Option<String>>) {
    let mut taken: Vec<String> = Vec::new();
    let handles: Vec<Option<String>> = members
        .iter()
        .map(|(_, name)| {
            let base = sanitize_handle(name.as_ref())?;
            let mut handle = base.clone();
            let mut n = 1;
            while taken.iter().any(|t| t.eq_ignore_ascii_case(&handle)) {
                n += 1;
                handle = format!("{base}-{n}");
            }
            taken.push(handle.clone());
            Some(handle)
        })
        .collect();
    (taken, handles)
}

/// Assigns unique handles in roster order: a member's own name (`sanitize_handle`) when it has
/// one, else `<slug>` from its model. Names are taken first, so a generated handle never takes a
/// chosen one; any repeat (compared ignoring case) gets `-2`, `-3`, ...
pub fn assign_named_handles<M: AsRef<str>, N: AsRef<str>>(members: &[(M, N)]) -> Vec<String> {
    let (mut taken, mut handles) = assign_chosen_names(members);
    for ((model, _), slot) in members.iter().zip(handles.iter_mut()) {
        if slot.is_some() {
            continue;
        }
        let slug = short_model_slug(model.as_ref());
        let mut handle = slug.clone();
        let mut n = 1;
        while taken.iter().any(|t| t.eq_ignore_ascii_case(&handle)) {
            n += 1;
            handle = format!("{slug}-{n}");
        }
        taken.push(handle.clone());
        *slot = Some(handle);
    }
    handles.into_iter().flatten().collect()
}

/// Assigns unique handles in roster order using legacy `<slug>-1`, `<slug>-2`, ... numbering for
/// unnamed members (kept for saved teams created before bare handles so their instructions stay
/// untouched).
pub fn assign_numbered_handles<M: AsRef<str>, N: AsRef<str>>(members: &[(M, N)]) -> Vec<String> {
    let (mut taken, mut handles) = assign_chosen_names(members);
    let mut counts: HashMap<String, usize> = HashMap::new();
    for ((model, _), slot) in members.iter().zip(handles.iter_mut()) {
        if slot.is_some() {
            continue;
        }
        let slug = short_model_slug(model.as_ref());
        let n = counts.entry(slug.clone()).or_insert(0);
        let handle = loop {
            *n += 1;
            let candidate = format!("{slug}-{n}");
            if !taken.iter().any(|t| t.eq_ignore_ascii_case(&candidate)) {
                break candidate;
            }
        };
        taken.push(handle.clone());
        *slot = Some(handle);
    }
    handles.into_iter().flatten().collect()
}

/// Assigns handles using bare slugs when `bare` is true, or legacy `-1` numbering when false.
pub fn assign_team_handles<M: AsRef<str>, N: AsRef<str>>(
    members: &[(M, N)],
    bare: bool,
) -> Vec<String> {
    if bare {
        assign_named_handles(members)
    } else {
        assign_numbered_handles(members)
    }
}

/// Assigns deterministic, unique handles `<slug>` (with `-2`, `-3`, ... on repeats) in roster order.
pub fn assign_handles<S: AsRef<str>>(model_ids: &[S]) -> Vec<String> {
    let members: Vec<(&str, &str)> = model_ids.iter().map(|m| (m.as_ref(), "")).collect();
    assign_named_handles(&members)
}

fn is_version_token(tok: &str) -> bool {
    !tok.is_empty() && tok.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn collapse_dashes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_dash = false;
    for c in s.chars() {
        if c == '-' {
            if !prev_dash {
                out.push(c);
            }
            prev_dash = true;
        } else {
            out.push(c);
            prev_dash = false;
        }
    }
    out
}

/// Segment of an assistant message split into user-only text and `<broadcast>` blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSegment {
    Plain(String),
    /// `targets` is empty for the whole team.
    Broadcast {
        targets: Vec<String>,
        content: String,
        steer: bool,
    },
}

/// One `<broadcast>` message; `targets` is empty for the whole team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadcastPayload {
    pub targets: Vec<String>,
    pub content: String,
    pub steer: bool,
}

const OPEN_TAG: &str = "<broadcast";

/// Parses an opening `<broadcast>` / `<broadcast to="@a, @b" steer="true">` tag at the start of `s`.
/// `#` targets are still accepted on read. Returns the tag's byte length, its lenient `to`
/// handles (empty = everyone), and whether `steer` is true. The tag must close with `>` on the
/// same line.
fn parse_open_tag(s: &str) -> Option<(usize, Vec<String>, bool)> {
    if !starts_with_ci(s, OPEN_TAG) {
        return None;
    }
    let rest = &s[OPEN_TAG.len()..];
    if rest.starts_with('>') {
        return Some((OPEN_TAG.len() + 1, Vec::new(), false));
    }
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let gt = rest.find(['>', '\n'])?;
    if !rest[gt..].starts_with('>') {
        return None;
    }
    let (targets, steer) = parse_attrs(&rest[..gt]);
    Some((OPEN_TAG.len() + gt + 1, targets, steer))
}

/// Parses `to` and `steer` attributes in any order. Attribute names are matched only outside
/// quoted values; an unquoted `to` list runs to the tag end or until whitespace followed by
/// `name=`.
fn parse_attrs(attrs: &str) -> (Vec<String>, bool) {
    let mut targets = Vec::new();
    let mut saw_to = false;
    let mut steer = false;
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-'))
        {
            i += 1;
        }
        if i == name_start {
            i += attrs[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let name = &attrs[name_start..i];
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b'=') {
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let (value, end) = match bytes.get(j) {
            Some(&q @ (b'"' | b'\'')) => {
                let start = j + 1;
                let close = attrs[start..]
                    .find(q as char)
                    .map_or(attrs.len(), |p| start + p);
                (&attrs[start..close], (close + 1).min(attrs.len()))
            }
            _ => {
                let start = j;
                let mut k = j;
                while k < bytes.len() {
                    if bytes[k].is_ascii_whitespace() && starts_attr_at(attrs, k) {
                        break;
                    }
                    k += attrs[k..].chars().next().map_or(1, char::len_utf8);
                }
                (&attrs[start..k], k)
            }
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("to") && !saw_to {
            saw_to = true;
            targets = split_to_targets(value);
        } else if name.eq_ignore_ascii_case("steer") {
            steer = value.eq_ignore_ascii_case("true");
        }
        i = end;
    }
    (targets, steer)
}

/// Whether `s[i..]`, skipping whitespace, begins `name=` (with optional spaces around `=`).
fn starts_attr_at(s: &str, i: usize) -> bool {
    let trimmed = s[i..].trim_start();
    let name_len = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .count();
    if name_len == 0 {
        return false;
    }
    trimmed[name_len..].trim_start().starts_with('=')
}

fn split_to_targets(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for h in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let h = h
            .trim()
            .trim_start_matches(['@', '#'])
            .trim_end_matches([':', ';', '.']);
        if !h.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(h)) {
            out.push(h.to_string());
        }
    }
    out
}

/// Splits assistant text into plain (user-only) and `<broadcast>...</broadcast>` segments,
/// ignoring any tags inside fenced markdown code blocks (```` ``` ```` or `~~~`, both outside and
/// inside broadcasts) and inside inline backtick code spans.
pub fn split_broadcast_segments(text: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let mut plain = String::new();
    let mut broadcast = String::new();
    let mut in_broadcast = false;
    let mut open_raw = String::new();
    let mut open_targets: Vec<String> = Vec::new();
    let mut open_steer = false;
    let mut fence: Option<(char, usize)> = None;

    for raw_line in text.split_inclusive('\n') {
        let trimmed_start = raw_line.trim_start();
        if let Some((fch, flen)) = fence {
            if in_broadcast {
                broadcast.push_str(raw_line);
            } else {
                plain.push_str(raw_line);
            }
            if is_closing_fence(trimmed_start, fch, flen) {
                fence = None;
            }
            continue;
        }
        if let Some((fch, flen)) = opening_fence(trimmed_start) {
            if in_broadcast {
                broadcast.push_str(raw_line);
            } else {
                plain.push_str(raw_line);
            }
            fence = Some((fch, flen));
            continue;
        }

        // Scan the line byte-by-byte while skipping inline backtick code spans.
        let bytes = raw_line.as_bytes();
        let mut i = 0;
        let mut inline_ticks: Option<usize> = None;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let run_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                let chunk = &raw_line[i..i + run_len];
                if in_broadcast {
                    broadcast.push_str(chunk);
                } else {
                    plain.push_str(chunk);
                }
                match inline_ticks {
                    None => inline_ticks = Some(run_len),
                    Some(n) if n == run_len => inline_ticks = None,
                    Some(_) => {}
                }
                i += run_len;
                continue;
            }
            if inline_ticks.is_none() {
                if in_broadcast {
                    if starts_with_ci(&raw_line[i..], "</broadcast>") {
                        let content = crate::checks::strip_checks(&broadcast).trim().to_string();
                        broadcast.clear();
                        if !content.is_empty() {
                            segments.push(TextSegment::Broadcast {
                                targets: std::mem::take(&mut open_targets),
                                content,
                                steer: open_steer,
                            });
                        }
                        open_steer = false;
                        in_broadcast = false;
                        i += "</broadcast>".len();
                        continue;
                    }
                    if let Some((len, targets, steer)) = parse_open_tag(&raw_line[i..]) {
                        // Malformed unclosed outer `<broadcast>`: flush it as plain text and
                        // start a fresh broadcast from this opening tag.
                        plain.push_str(&open_raw);
                        plain.push_str(&broadcast);
                        broadcast.clear();
                        let p = plain.trim().to_string();
                        plain.clear();
                        if !p.is_empty() {
                            segments.push(TextSegment::Plain(p));
                        }
                        open_raw = raw_line[i..i + len].to_string();
                        open_targets = targets;
                        open_steer = steer;
                        i += len;
                        continue;
                    }
                } else if let Some((len, targets, steer)) = parse_open_tag(&raw_line[i..]) {
                    let p = plain.trim().to_string();
                    plain.clear();
                    if !p.is_empty() {
                        segments.push(TextSegment::Plain(p));
                    }
                    in_broadcast = true;
                    open_raw = raw_line[i..i + len].to_string();
                    open_targets = targets;
                    open_steer = steer;
                    i += len;
                    continue;
                }
            }
            let ch = raw_line[i..].chars().next().unwrap_or('\0');
            let clen = ch.len_utf8();
            if in_broadcast {
                broadcast.push(ch);
            } else {
                plain.push(ch);
            }
            i += clen;
        }
    }

    if in_broadcast {
        // Unclosed `<broadcast>` tag: treat as plain text so nothing is silently lost.
        plain.push_str(&open_raw);
        plain.push_str(&broadcast);
    }
    let p = plain.trim().to_string();
    if !p.is_empty() {
        segments.push(TextSegment::Plain(p));
    }
    segments
}

/// What a message's requested `to` handles mean against the team's active handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetResolution {
    /// The whole team (no request, or a request with nothing valid left).
    All,
    /// Canonical handles of the teammates to notify (never the sender).
    Only(Vec<String>),
    /// Every requested name resolved to the sender: the message is kept in the Team feed but
    /// delivered to nobody.
    Nobody,
}

/// One requested name against handles, requiring a unique hit: exact, then unique prefix either
/// way, then edit distance <= 1 for 4+ character handles.
pub(crate) fn match_one<'a>(want: &str, handles: &'a [String]) -> Option<&'a str> {
    let want_lower = want.to_lowercase();
    let exact: Vec<&String> = handles
        .iter()
        .filter(|h| h.to_lowercase() == want_lower)
        .collect();
    if exact.len() == 1 {
        return Some(exact[0]);
    }
    if !exact.is_empty() {
        return None;
    }
    // A numbered target (`base-3`) never guesses inside a numbered family: if two or more
    // handles are `base` or `base-<digits>`, no prefix or edit-distance match is allowed.
    if let Some(base) = numbered_base(&want_lower) {
        let family = handles
            .iter()
            .filter(|handle| {
                let hl = handle.to_lowercase();
                hl == base || numbered_base(&hl).is_some_and(|b| b == base)
            })
            .count();
        if family >= 2 {
            return None;
        }
    }
    let prefix: Vec<&String> = handles
        .iter()
        .filter(|h| {
            let hl = h.to_lowercase();
            hl.starts_with(&want_lower) || want_lower.starts_with(&hl)
        })
        .collect();
    if prefix.len() == 1 {
        return Some(prefix[0]);
    }
    if !prefix.is_empty() || want.chars().count() < 4 {
        return None;
    }
    let fuzzy: Vec<&String> = handles
        .iter()
        .filter(|h| h.chars().count() >= 4 && within_one_edit(&h.to_lowercase(), &want_lower))
        .collect();
    if fuzzy.len() == 1 {
        Some(fuzzy[0])
    } else {
        None
    }
}

/// `base` of a lowercase handle shaped `base-<digits>` (non-empty base and digits).
fn numbered_base(handle: &str) -> Option<&str> {
    let (base, digits) = handle.rsplit_once('-')?;
    (!base.is_empty() && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
        .then_some(base)
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let (mut i, mut j, mut edits) = (0, 0, 0);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            if short.len() == long.len() {
                i += 1;
            }
            j += 1;
        }
    }
    edits + (long.len() - j) + (short.len() - i) <= 1
}

/// Resolves a message's requested `to` handles against the team's `handles`: exact, then unique
/// prefix either way, then edit distance <= 1 for 4+ character handles (requiring a unique hit).
/// Empty `requested` means the whole team. A resolved teammate wins over unknown or self names;
/// when no teammate resolves, an unknown/ambiguous name falls back to the whole team, while all
/// names resolving to the sender mean nobody.
pub fn resolve_targets(requested: &[String], handles: &[String], sender: &str) -> TargetResolution {
    if requested.is_empty() {
        return TargetResolution::All;
    }
    let mut out: Vec<String> = Vec::new();
    let mut any_bad = false;
    for want in requested {
        match match_one(want, handles) {
            Some(h) if h.eq_ignore_ascii_case(sender) => {}
            Some(h) => {
                if !out.iter().any(|x| x.eq_ignore_ascii_case(h)) {
                    out.push(h.to_string());
                }
            }
            None => any_bad = true,
        }
    }
    if !out.is_empty() {
        TargetResolution::Only(out)
    } else if any_bad {
        TargetResolution::All
    } else {
        TargetResolution::Nobody
    }
}

/// What a broadcast means once a team has (or lacks) a Lead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Today's rules, unchanged.
    Team(TargetResolution),
    /// Deliver to `targets`. `requested` is non-empty only when the sender named someone else.
    To {
        targets: Vec<String>,
        requested: Vec<String>,
    },
    /// The Lead named no teammate.
    Undelivered,
}

/// Routes a broadcast against `handles` with optional `lead`. Without a Lead this is today's
/// `resolve_targets`. With a Lead, members reach the Lead by default; under Open discussion they
/// reach named peers directly. The Lead reaches only teammates it names, and naming no valid
/// teammate leaves the Lead's message undelivered.
pub fn route_broadcast(
    requested: &[String],
    handles: &[String],
    sender: &str,
    lead: Option<&str>,
    open: bool,
) -> Route {
    let Some(lead) = lead else {
        return Route::Team(resolve_targets(requested, handles, sender));
    };
    let sender_is_lead = sender.eq_ignore_ascii_case(lead);
    let mut matched: Vec<String> = Vec::new();
    for want in requested {
        if let Some(h) = match_one(want, handles) {
            if h.eq_ignore_ascii_case(sender) {
                continue;
            }
            if !matched.iter().any(|m| m.eq_ignore_ascii_case(h)) {
                matched.push(h.to_string());
            }
        }
    }
    if sender_is_lead {
        if matched.is_empty() {
            Route::Undelivered
        } else {
            Route::To {
                targets: matched,
                requested: Vec::new(),
            }
        }
    } else if open && !matched.is_empty() {
        Route::To {
            targets: matched,
            requested: Vec::new(),
        }
    } else {
        let peers: Vec<String> = matched
            .into_iter()
            .filter(|h| !h.eq_ignore_ascii_case(lead))
            .collect();
        Route::To {
            targets: vec![lead.to_string()],
            requested: peers,
        }
    }
}

/// Extracts non-empty `<broadcast>...</broadcast>` payloads, ignoring fenced markdown code blocks
/// and inline backtick code spans.
pub fn extract_broadcasts(text: &str) -> Vec<BroadcastPayload> {
    split_broadcast_segments(text)
        .into_iter()
        .filter_map(|seg| match seg {
            TextSegment::Broadcast {
                targets,
                content,
                steer,
            } => Some(BroadcastPayload {
                targets,
                content,
                steer,
            }),
            TextSegment::Plain(_) => None,
        })
        .collect()
}

enum LandSegment {
    Text(String),
    Land(String),
}

/// Splits text into plain pieces and `<land>...</land>` tag contents, with the same fenced and
/// inline code skipping as [`split_broadcast_segments`].
fn split_land_segments(text: &str) -> Vec<LandSegment> {
    let mut segments = Vec::new();
    let mut plain = String::new();
    let mut land = String::new();
    let mut in_land = false;
    let mut open_raw = String::new();
    let mut fence: Option<(char, usize)> = None;

    for raw_line in text.split_inclusive('\n') {
        let trimmed_start = raw_line.trim_start();
        if let Some((fch, flen)) = fence {
            if in_land {
                land.push_str(raw_line);
            } else {
                plain.push_str(raw_line);
            }
            if is_closing_fence(trimmed_start, fch, flen) {
                fence = None;
            }
            continue;
        }
        if let Some((fch, flen)) = opening_fence(trimmed_start) {
            if in_land {
                land.push_str(raw_line);
            } else {
                plain.push_str(raw_line);
            }
            fence = Some((fch, flen));
            continue;
        }

        let bytes = raw_line.as_bytes();
        let mut i = 0;
        let mut inline_ticks: Option<usize> = None;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let run_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                let chunk = &raw_line[i..i + run_len];
                if in_land {
                    land.push_str(chunk);
                } else {
                    plain.push_str(chunk);
                }
                match inline_ticks {
                    None => inline_ticks = Some(run_len),
                    Some(n) if n == run_len => inline_ticks = None,
                    Some(_) => {}
                }
                i += run_len;
                continue;
            }
            if inline_ticks.is_none() {
                if in_land {
                    if starts_with_ci(&raw_line[i..], "</land>") {
                        segments.push(LandSegment::Land(std::mem::take(&mut land)));
                        in_land = false;
                        open_raw.clear();
                        i += "</land>".len();
                        continue;
                    }
                } else if starts_with_ci(&raw_line[i..], "<land>") {
                    if !plain.is_empty() {
                        segments.push(LandSegment::Text(std::mem::take(&mut plain)));
                    }
                    in_land = true;
                    open_raw = raw_line[i..i + "<land>".len()].to_string();
                    i += "<land>".len();
                    continue;
                }
            }
            let ch = raw_line[i..].chars().next().unwrap_or('\0');
            let clen = ch.len_utf8();
            if in_land {
                land.push(ch);
            } else {
                plain.push(ch);
            }
            i += clen;
        }
    }
    if in_land {
        plain.push_str(&open_raw);
        plain.push_str(&land);
    }
    if !plain.is_empty() {
        segments.push(LandSegment::Text(plain));
    }
    segments
}

/// Raw target names inside each `<land>...</land>` tag. A tag in code or inside a broadcast is only
/// a mention, and one holding another tag was never closed: none of them land anything.
pub fn extract_land_tags(text: &str) -> Vec<Vec<String>> {
    split_broadcast_segments(text)
        .iter()
        .filter_map(|seg| match seg {
            TextSegment::Plain(plain) => Some(split_land_segments(plain)),
            TextSegment::Broadcast { .. } => None,
        })
        .flatten()
        .filter_map(|seg| match seg {
            LandSegment::Land(raw) if !raw.contains('<') => {
                let names = split_to_targets(&raw);
                (!names.is_empty()).then_some(names)
            }
            _ => None,
        })
        .collect()
}

/// Canonical handles the Lead's `<land>` tags name, resolved like broadcast targets with
/// [`match_one`]; unknown or ambiguous names are skipped and order is kept without repeats.
pub fn extract_lands(text: &str, handles: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in extract_land_tags(text) {
        for name in tag {
            if let Some(handle) = match_one(&name, handles) {
                if !out.iter().any(|seen| seen.eq_ignore_ascii_case(handle)) {
                    out.push(handle.to_string());
                }
            }
        }
    }
    out
}

/// Replaces each `<land>...</land>` tag with the display line `Landing @handle's work`, keeping
/// code blocks and inline code untouched.
pub fn format_land_tags(text: &str) -> String {
    let mut out = String::new();
    for seg in split_land_segments(text) {
        match seg {
            LandSegment::Text(raw) => out.push_str(&raw),
            // Never closed, so it lands nothing: shown as it was written.
            LandSegment::Land(raw) if raw.contains('<') => {
                out.push_str(&format!("<land>{raw}</land>"));
            }
            LandSegment::Land(raw) => {
                let names = split_to_targets(&raw);
                if !names.is_empty() {
                    let list = names
                        .iter()
                        .map(|name| format!("@{}", name.trim_start_matches('@')))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("Landing {list}'s work"));
                }
            }
        }
    }
    out
}

/// Parses an optional leading `@<handle>: <message>` prefix against the active team `handles`.
/// Requires no whitespace between `@` and the handle (so `@ handle:` is not a target).
/// Returns `(Some(canonical_handle), trimmed_body)` when the handle matches (even if `body` is
/// empty, so callers ignore an empty targeted command instead of broadcasting it to everyone);
/// otherwise `(None, trimmed_text)` (send to all).
pub fn parse_user_target<'a>(text: &'a str, handles: &[String]) -> (Option<String>, &'a str) {
    let trimmed = text.trim();
    if let Some(after_at) = trimmed.strip_prefix('@') {
        if let Some((candidate, rest)) = after_at.split_once(':') {
            // Disallow whitespace after `@` so `@ opus-1: notes` stays untargeted.
            if !candidate.starts_with(char::is_whitespace) {
                let candidate = candidate.trim_end();
                if let Some(matched) = handles.iter().find(|h| h.eq_ignore_ascii_case(candidate)) {
                    return (Some(matched.clone()), rest.trim());
                }
            }
        }
    }
    (None, trimmed)
}

pub(crate) fn opening_fence(trimmed_start: &str) -> Option<(char, usize)> {
    let first = trimmed_start.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed_start.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    // CommonMark: backtick info strings cannot contain backticks.
    if first == '`' && trimmed_start[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

pub(crate) fn is_closing_fence(trimmed_start: &str, fch: char, flen: usize) -> bool {
    let count = trimmed_start.chars().take_while(|&c| c == fch).count();
    count >= flen && trimmed_start[count..].trim().is_empty()
}

/// Case-insensitive ASCII prefix match.
pub(crate) fn starts_with_ci(haystack: &str, needle_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    h.len() >= n.len()
        && h[..n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_slugs_for_real_models() {
        assert_eq!(short_model_slug("claude-opus-4-6"), "opus");
        assert_eq!(short_model_slug("claude-sonnet-4-6"), "sonnet");
        assert_eq!(short_model_slug("claude-haiku-4-5-20251001"), "haiku");
        assert_eq!(short_model_slug("opus"), "opus");
        assert_eq!(short_model_slug("gemini-4-neon"), "neon");
        assert_eq!(short_model_slug("gemini-4-neon-high"), "neon");
        assert_eq!(short_model_slug("gemini-3.8-flash"), "flash");
        assert_eq!(
            short_model_slug("gemini-pro-orchestrator-neon"),
            "orchestrator-neon"
        );
        assert_eq!(short_model_slug("us.anthropic.claude-sonnet-4-6"), "sonnet");
        assert_eq!(short_model_slug(""), "agent");
    }

    #[test]
    fn chosen_names_are_cleaned_and_unique() {
        assert_eq!(
            sanitize_handle(" #Ada Lovelace! "),
            Some("Ada-Lovelace".into())
        );
        assert_eq!(
            sanitize_handle("@Ada Lovelace!"),
            Some("Ada-Lovelace".into())
        );
        assert_eq!(sanitize_handle("a:b"), Some("ab".into()));
        assert_eq!(sanitize_handle("José"), Some("José".into()));
        assert_eq!(sanitize_handle("  # "), None);
        assert_eq!(sanitize_handle("  @ "), None);
        // Nothing visible, nothing taken: space, no-break space, zero-width and blank letters.
        for blank in [
            "",
            " \t",
            "\u{a0}",
            "\u{200b}\u{200d}\u{feff}",
            "\u{3164}\u{115f}",
            "\u{2800}",
        ] {
            assert_eq!(sanitize_handle(blank), None, "{blank:?}");
        }
        assert_eq!(sanitize_handle("\u{200b}Ada\u{3164}"), Some("Ada".into()));
        assert_eq!(sanitize_handle(&"x".repeat(40)).map(|h| h.len()), Some(24));
        let named = assign_named_handles(&[
            ("claude-opus-4-7", "opus"),
            ("claude-opus-4-7", ""),
            ("claude-sonnet-4-6", "Ada"),
            ("claude-sonnet-4-6", "ada"),
            ("claude-sonnet-4-6", ""),
        ]);
        assert_eq!(named, ["opus", "opus-2", "Ada", "ada-2", "sonnet"]);
        let plain = assign_named_handles(&[("claude-opus-4-7", ""), ("claude-opus-4-7", "")]);
        assert_eq!(
            plain,
            assign_handles(&["claude-opus-4-7", "claude-opus-4-7"])
        );
    }

    #[test]
    fn assign_handles_numbers_per_slug() {
        let handles = assign_handles(&[
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "claude-sonnet-4-6",
            "gemini-4-neon",
        ]);
        assert_eq!(handles, ["opus", "sonnet", "sonnet-2", "neon"]);
    }

    #[test]
    fn checks_blocks_are_stripped_only_inside_broadcasts() {
        let text = "Done.\n\n```checks\npass | lint | Clean | cargo clippy\n```\n                    <broadcast>\nPlan.\n```checks\nfail | e2e | Opens a session | npm run e2e\n```\n</broadcast>\n                    ```checks\nview\n```";
        let segs = split_broadcast_segments(text);
        let broadcast = segs
            .iter()
            .find_map(|s| match s {
                TextSegment::Broadcast { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .expect("broadcast");
        assert_eq!(broadcast, "Plan.");
        let plain = segs
            .iter()
            .find_map(|s| match s {
                TextSegment::Plain(content) => Some(content.as_str()),
                _ => None,
            })
            .expect("plain");
        assert!(plain.contains("pass | lint | Clean | cargo clippy"));
        assert!(plain.contains("```checks"));
    }

    #[test]
    fn broadcast_parser_extracts_and_ignores_code_fences() {
        let text = concat!(
            "Starting work for the user.\n",
            "```xml\n",
            "<broadcast>example inside code block</broadcast>\n",
            "```\n",
            "<broadcast>\n",
            "Plan ready:\n",
            "- @sonnet-1: API\n",
            "</broadcast>\n",
            "User note after.\n",
            "<BROADCAST>Second note</BROADCAST>\n",
            "<broadcast>   </broadcast>"
        );
        let broadcasts = extract_broadcasts(text);
        let bodies: Vec<&str> = broadcasts.iter().map(|b| b.content.as_str()).collect();
        assert_eq!(bodies, ["Plan ready:\n- @sonnet-1: API", "Second note"]);
        assert!(broadcasts.iter().all(|b| b.targets.is_empty()));
        let segs = split_broadcast_segments(text);
        assert!(
            matches!(&segs[0], TextSegment::Plain(p) if p.contains("example inside code block"))
        );
        assert!(
            matches!(&segs[1], TextSegment::Broadcast { content: b, .. } if b.starts_with("Plan ready:"))
        );
        assert!(matches!(&segs[2], TextSegment::Plain(p) if p == "User note after."));
        assert!(
            matches!(&segs[3], TextSegment::Broadcast { content: b, .. } if b == "Second note")
        );
    }

    #[test]
    fn broadcast_tags_in_a_canvas_script_are_not_broadcasts() {
        let canvas = "```canvas Chat\n<script>\n\
                      send(\"<broadcast>from the page</broadcast>\");\n</script>\n```";
        let text = format!("{canvas}\n<broadcast>real</broadcast>");
        assert_eq!(
            split_broadcast_segments(&text),
            [
                TextSegment::Plain(canvas.into()),
                TextSegment::Broadcast {
                    targets: vec![],
                    content: "real".into(),
                    steer: false,
                },
            ]
        );
    }

    #[test]
    fn unclosed_broadcast_stays_plain_text() {
        let text = "Intro\n<broadcast>unfinished message";
        assert!(extract_broadcasts(text).is_empty());
        let segs = split_broadcast_segments(text);
        assert_eq!(segs.len(), 2);
        assert!(matches!(&segs[1], TextSegment::Plain(p) if p.contains("unfinished message")));
    }

    #[test]
    fn resolve_targets_canonicalizes_and_falls_back_to_everyone() {
        let handles: Vec<String> = ["opus-1", "sonnet-1", "neon-1"].map(String::from).to_vec();
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            resolve_targets(&req(&["NEON-1", "sonnet-1", "neon-1"]), &handles, "opus-1"),
            TargetResolution::Only(vec!["neon-1".into(), "sonnet-1".into()])
        );
        assert_eq!(
            resolve_targets(&[], &handles, "opus-1"),
            TargetResolution::All
        );
        // Self plus a valid teammate sends only to that teammate.
        assert_eq!(
            resolve_targets(&req(&["opus-1", "sonnet-1"]), &handles, "opus-1"),
            TargetResolution::Only(vec!["sonnet-1".into()])
        );
        // Self and an unknown name fall back to the whole team.
        assert_eq!(
            resolve_targets(&req(&["opus-1", "ghost"]), &handles, "opus-1"),
            TargetResolution::All
        );
        // Only itself: kept in the Team feed but delivered to nobody.
        assert_eq!(
            resolve_targets(&req(&["opus-1"]), &handles, "opus-1"),
            TargetResolution::Nobody
        );
        // A valid teammate wins over unknown names.
        assert_eq!(
            resolve_targets(&req(&["ghost", "neon-1"]), &handles, "opus-1"),
            TargetResolution::Only(vec!["neon-1".into()])
        );
    }

    #[test]
    fn resolve_targets_matches_unique_prefixes_and_typos() {
        let handles: Vec<String> = ["opus-1", "sonnet-1", "neon-1"].map(String::from).to_vec();
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let only = |h: &str| TargetResolution::Only(vec![h.to_string()]);
        // Unique prefix either way.
        assert_eq!(
            resolve_targets(&req(&["son"]), &handles, "opus-1"),
            only("sonnet-1")
        );
        assert_eq!(
            resolve_targets(&req(&["sonnet-1x"]), &handles, "opus-1"),
            only("sonnet-1")
        );
        // One edit for 4+ character handles.
        assert_eq!(
            resolve_targets(&req(&["sonet-1"]), &handles, "opus-1"),
            only("sonnet-1")
        );
        assert_eq!(
            resolve_targets(&req(&["neon-2"]), &handles, "opus-1"),
            only("neon-1")
        );
        // Ambiguous prefixes or typos fall back to the whole team.
        let two = vec!["opus-1".to_string(), "opus-2".to_string()];
        assert_eq!(
            resolve_targets(&req(&["op"]), &two, "ppus-9"),
            TargetResolution::All
        );
        let near = vec!["sonnet-1".to_string(), "sonnet-2".to_string()];
        assert_eq!(
            resolve_targets(&req(&["sonnet-3"]), &near, "opus-1"),
            TargetResolution::All
        );
    }

    #[test]
    fn a_numbered_family_does_not_match_a_sibling_by_prefix_or_typo() {
        let handles: Vec<String> = ["lead", "opus", "opus-2"].map(String::from).to_vec();
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            resolve_targets(&req(&["opus-3"]), &handles, "lead"),
            TargetResolution::All
        );
        assert_eq!(
            route_broadcast(&req(&["opus-3"]), &handles, "lead", Some("lead"), false),
            Route::Undelivered
        );
        assert_eq!(
            route_broadcast(&req(&["opus-2"]), &handles, "lead", Some("lead"), false),
            Route::To {
                targets: vec!["opus-2".into()],
                requested: Vec::new(),
            }
        );
        assert!(extract_lands("<land>@opus-3</land>", &handles).is_empty());
        assert_eq!(extract_lands("<land>@opus</land>", &handles), ["opus"]);
        assert_eq!(extract_lands("<land>@opus-2</land>", &handles), ["opus-2"]);
        // A numbered request never prefix- or typo-matches a numbered sibling.
        let numbered: Vec<String> = ["opus-1", "opus-2"].map(String::from).to_vec();
        assert!(extract_lands("<land>@opus-3</land>", &numbered).is_empty());
        assert_eq!(
            resolve_targets(&req(&["opus-3"]), &numbered, "lead"),
            TargetResolution::All
        );
        // An exact member of a numbered family still matches.
        let three = ["opus".to_string(), "opus-2".into(), "opus-3".into()];
        assert_eq!(
            resolve_targets(&req(&["opus-3"]), &three, "lead"),
            TargetResolution::Only(vec!["opus-3".into()])
        );
    }

    #[test]
    fn parse_user_target_matches_active_handles_only() {
        let handles = vec!["opus-1".into(), "sonnet-1".into(), "neon-1".into()];
        assert_eq!(
            parse_user_target("@opus-1: Plan Feature X", &handles),
            (Some("opus-1".into()), "Plan Feature X")
        );
        assert_eq!(
            parse_user_target("@OPUS-1: case insensitive", &handles),
            (Some("opus-1".into()), "case insensitive")
        );
        // `#handle:` no longer targets a member; it is plain text.
        assert_eq!(
            parse_user_target("#opus-1: old prefix", &handles),
            (None, "#opus-1: old prefix")
        );
        assert_eq!(
            parse_user_target("# Heading: not a handle", &handles),
            (None, "# Heading: not a handle")
        );
        assert_eq!(
            parse_user_target("Everyone work together", &handles),
            (None, "Everyone work together")
        );
        assert_eq!(
            parse_user_target("@opus-1:   ", &handles),
            (Some("opus-1".into()), "")
        );
        assert_eq!(
            parse_user_target("@ opus-1: no space after symbol", &handles),
            (None, "@ opus-1: no space after symbol")
        );
    }

    #[test]
    fn broadcast_parser_ignores_inline_backticks_and_handles_fences_inside_and_nested() {
        // Inline code spans must never trigger a broadcast.
        assert!(extract_broadcasts("Use `<broadcast>` and `</broadcast>` tags.").is_empty());
        assert!(extract_broadcasts("Inline ``<broadcast>nope</broadcast>`` text.").is_empty());
        assert!(extract_broadcasts("```<broadcast>single-line</broadcast>```").is_empty());

        // Code fence inside a broadcast containing `</broadcast>` must not close it prematurely.
        let fenced_inside = concat!(
            "<broadcast>\n",
            "Check this snippet:\n",
            "```xml\n",
            "</broadcast>\n",
            "```\n",
            "Still part of the broadcast.\n",
            "</broadcast>"
        );
        let got = extract_broadcasts(fenced_inside);
        assert_eq!(got.len(), 1);
        assert!(got[0].content.contains("Still part of the broadcast."));

        // Malformed unclosed outer tag followed by a real tag keeps only the real broadcast.
        let nested = "oops <broadcast>unclosed <broadcast>real café</broadcast>";
        let got = extract_broadcasts(nested);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].content, "real café");
    }

    fn targets_of(text: &str) -> Vec<Vec<String>> {
        extract_broadcasts(text)
            .into_iter()
            .map(|b| b.targets)
            .collect()
    }

    #[test]
    fn broadcast_to_attribute_is_parsed_leniently() {
        let one = vec![vec!["opus-1".to_string()]];
        for tag in [
            r##"<broadcast to="@opus-1">x</broadcast>"##,
            r#"<broadcast to="opus-1">x</broadcast>"#,
            r##"<broadcast to="#opus-1">x</broadcast>"##,
            "<broadcast to='@opus-1'>x</broadcast>",
            "<broadcast to=@opus-1>x</broadcast>",
            "<broadcast to='#opus-1'>x</broadcast>",
            "<broadcast to=#opus-1>x</broadcast>",
            "<broadcast to=opus-1>x</broadcast>",
            r##"<BROADCAST TO = "@opus-1" >x</BROADCAST>"##,
            r##"<BROADCAST TO = "#opus-1" >x</BROADCAST>"##,
        ] {
            assert_eq!(targets_of(tag), one, "{tag}");
        }
        let two = vec![vec!["opus-1".to_string(), "sonnet-1".to_string()]];
        for tag in [
            r##"<broadcast to="@opus-1, @sonnet-1">x</broadcast>"##,
            r##"<broadcast to="#opus-1, #sonnet-1">x</broadcast>"##,
            r##"<broadcast to="@opus-1 @sonnet-1">x</broadcast>"##,
            r##"<broadcast to="#opus-1 #sonnet-1">x</broadcast>"##,
            r##"<broadcast to="opus-1,sonnet-1,OPUS-1">x</broadcast>"##,
            "<broadcast to=@opus-1, @sonnet-1>x</broadcast>",
            "<broadcast to=#opus-1, #sonnet-1>x</broadcast>",
        ] {
            assert_eq!(targets_of(tag), two, "{tag}");
        }
        for tag in [
            r##"<broadcast to="@#opus-1">x</broadcast>"##,
            r#"<broadcast to="@opus-1">x</broadcast>"#,
            r##"<broadcast to="#opus-1:">x</broadcast>"##,
            r#"<broadcast to="opus-1.">x</broadcast>"#,
        ] {
            assert_eq!(targets_of(tag), one, "{tag}");
        }
        assert_eq!(
            targets_of("<broadcast>x</broadcast>"),
            [Vec::<String>::new()]
        );
        assert_eq!(
            targets_of(r#"<broadcast to="">x</broadcast>"#),
            [Vec::<String>::new()]
        );
        assert_eq!(
            targets_of("<broadcast foo=1>x</broadcast>"),
            [Vec::<String>::new()]
        );
        // A word merely ending in `to` is not the attribute.
        assert_eq!(
            targets_of("<broadcast onto=a>x</broadcast>"),
            [Vec::<String>::new()]
        );
    }

    #[test]
    fn directed_broadcast_tags_respect_code_and_unclosed_rules() {
        assert!(extract_broadcasts(r#"Use `<broadcast to="a">x</broadcast>`."#).is_empty());
        let fenced = "```\n<broadcast to=\"a\">x</broadcast>\n```";
        assert!(extract_broadcasts(fenced).is_empty());
        let unclosed = r#"Hi <broadcast to="opus-1">never closed"#;
        assert!(extract_broadcasts(unclosed).is_empty());
        let segs = split_broadcast_segments(unclosed);
        assert!(matches!(&segs[1], TextSegment::Plain(p)
            if p.contains(r#"<broadcast to="opus-1">never closed"#)));
        // A tag split across lines is not a tag.
        assert!(extract_broadcasts("<broadcast to=\"a\"\n>x</broadcast>").is_empty());
        let nested = r#"<broadcast to="a">oops <broadcast to="b">real</broadcast>"#;
        let got = extract_broadcasts(nested);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].targets, ["b"]);
    }

    #[test]
    fn broadcast_steer_attribute_is_parsed_in_any_order() {
        let one = vec!["flash".to_string()];
        for tag in [
            r#"<broadcast to="@flash" steer="true">x</broadcast>"#,
            r#"<broadcast steer="true" to="@flash">x</broadcast>"#,
            "<broadcast to='@flash' steer='true'>x</broadcast>",
            "<broadcast steer='TRUE' to='@flash'>x</broadcast>",
            "<broadcast to=@flash steer=true>x</broadcast>",
            "<broadcast steer=True to=@flash>x</broadcast>",
            r#"<broadcast to="@flash" steer="TrUe">x</broadcast>"#,
        ] {
            let got = extract_broadcasts(tag);
            assert_eq!(got.len(), 1, "{tag}");
            assert_eq!(got[0].targets, one, "{tag}");
            assert!(got[0].steer, "{tag}");
        }

        for tag in [
            r#"<broadcast to="@flash" steer="false">x</broadcast>"#,
            r#"<broadcast to="@flash" steer="yes">x</broadcast>"#,
            "<broadcast to=@flash steer=1>x</broadcast>",
            r#"<broadcast to="@flash">x</broadcast>"#,
        ] {
            let got = extract_broadcasts(tag);
            assert_eq!(got.len(), 1, "{tag}");
            assert_eq!(got[0].targets, one, "{tag}");
            assert!(!got[0].steer, "{tag}");
        }

        // Unquoted `to` keeps a space-separated list when followed by `steer=`.
        for tag in [
            r#"<broadcast to=@opus-1, @sonnet-1 steer="true">x</broadcast>"#,
            r#"<broadcast to=@opus-1 @sonnet-1 steer=true>x</broadcast>"#,
            r#"<broadcast steer="true" to=@opus-1, @sonnet-1>x</broadcast>"#,
        ] {
            let got = extract_broadcasts(tag);
            assert_eq!(got.len(), 1, "{tag}");
            assert_eq!(
                got[0].targets,
                ["opus-1".to_string(), "sonnet-1".to_string()],
                "{tag}"
            );
            assert!(got[0].steer, "{tag}");
        }

        // `steer` without `to` is still parsed; the manager decides whether it applies.
        let got = extract_broadcasts(r#"<broadcast steer="true">x</broadcast>"#);
        assert_eq!(got.len(), 1);
        assert!(got[0].targets.is_empty());
        assert!(got[0].steer);

        // A quoted value containing `to=` never creates a target attribute.
        let got = extract_broadcasts(r#"<broadcast note="to=@flash" steer="true">x</broadcast>"#);
        assert_eq!(got.len(), 1);
        assert!(got[0].targets.is_empty());
        assert!(got[0].steer);
    }

    #[test]
    fn route_broadcast_follows_the_lead_table() {
        let handles: Vec<String> = ["lead", "a", "b"].map(String::from).to_vec();
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let lead_only = || Route::To {
            targets: vec!["lead".into()],
            requested: vec![],
        };
        let to = |targets: &[&str], requested: &[&str]| Route::To {
            targets: targets.iter().map(|s| s.to_string()).collect(),
            requested: requested.iter().map(|s| s.to_string()).collect(),
        };
        // No Lead: unchanged resolve_targets for anything.
        for requested in [vec![], req(&["a"]), req(&["ghost"]), req(&["a", "b"])] {
            assert_eq!(
                route_broadcast(&requested, &handles, "a", None, false),
                Route::Team(resolve_targets(&requested, &handles, "a"))
            );
        }
        // Member to member: always the Lead; peers are requested, without Lead or sender.
        for requested in [
            vec![],
            req(&["ghost"]),
            req(&["lead"]),
            req(&["LEAD", "a"]),
            req(&["a"]),
        ] {
            assert_eq!(
                route_broadcast(&requested, &handles, "a", Some("lead"), false),
                lead_only(),
                "{requested:?}"
            );
        }
        assert_eq!(
            route_broadcast(&req(&["b"]), &handles, "a", Some("lead"), false),
            to(&["lead"], &["b"])
        );
        assert_eq!(
            route_broadcast(
                &req(&["b", "lead", "B", "a", "ghost"]),
                &handles,
                "a",
                Some("lead"),
                false
            ),
            to(&["lead"], &["b"])
        );
        // Lead names teammates, or nothing valid.
        assert_eq!(
            route_broadcast(&req(&["a"]), &handles, "lead", Some("lead"), false),
            to(&["a"], &[])
        );
        assert_eq!(
            route_broadcast(&req(&["a", "b"]), &handles, "lead", Some("lead"), false),
            to(&["a", "b"], &[])
        );
        for requested in [
            vec![],
            req(&["ghost"]),
            req(&["lead"]),
            req(&["ghost", "lead"]),
        ] {
            assert_eq!(
                route_broadcast(&requested, &handles, "lead", Some("lead"), false),
                Route::Undelivered,
                "{requested:?}"
            );
        }
    }

    #[test]
    fn route_broadcast_with_open_discussion_routes_named_peers_directly() {
        let handles: Vec<String> = ["lead", "a", "b"].map(String::from).to_vec();
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let lead_only = || Route::To {
            targets: vec!["lead".into()],
            requested: vec![],
        };
        let to = |targets: &[&str]| Route::To {
            targets: targets.iter().map(|s| s.to_string()).collect(),
            requested: vec![],
        };
        // Member naming nobody, or nothing that matches, still reaches only the Lead.
        for requested in [vec![], req(&["ghost"]), req(&["a"])] {
            assert_eq!(
                route_broadcast(&requested, &handles, "a", Some("lead"), true),
                lead_only(),
                "{requested:?}"
            );
        }
        // Naming a peer goes to exactly the named teammates, without the Lead.
        assert_eq!(
            route_broadcast(&req(&["b"]), &handles, "a", Some("lead"), true),
            to(&["b"])
        );
        assert_eq!(
            route_broadcast(
                &req(&["B", "lead", "a", "ghost"]),
                &handles,
                "a",
                Some("lead"),
                true
            ),
            to(&["b", "lead"])
        );
        // The Lead's own rows do not depend on open discussion.
        for open in [false, true] {
            assert_eq!(
                route_broadcast(&req(&["a", "b"]), &handles, "lead", Some("lead"), open),
                to(&["a", "b"])
            );
            for requested in [vec![], req(&["ghost"]), req(&["lead"])] {
                assert_eq!(
                    route_broadcast(&requested, &handles, "lead", Some("lead"), open),
                    Route::Undelivered
                );
            }
        }
        // Without a Lead, open discussion changes nothing.
        for requested in [vec![], req(&["a"]), req(&["b", "ghost"])] {
            assert_eq!(
                route_broadcast(&requested, &handles, "a", None, true),
                route_broadcast(&requested, &handles, "a", None, false)
            );
            assert_eq!(
                route_broadcast(&requested, &handles, "a", None, true),
                Route::Team(resolve_targets(&requested, &handles, "a"))
            );
        }
    }

    #[test]
    fn multi_session_leader_reads_roles_and_defaults_to_none() {
        let mut multi = MultiSession {
            id: MultiSessionId(uuid::Uuid::from_u128(1)),
            workspace_id: WorkspaceId(uuid::Uuid::from_u128(2)),
            title: "t".into(),
            preview_snippet: String::new(),
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
            team_id: None,
            archived: false,
            roles: vec![],
            style: None,

            inline_instructions: None,
        };
        assert_eq!(multi.leader(), None);
        multi.roles = vec![
            MemberRole {
                handle: "a".into(),
                role: "Builder".into(),
            },
            MemberRole {
                handle: "b".into(),
                role: "Lead".into(),
            },
        ];
        assert_eq!(multi.leader(), Some("b"));
        assert!(!multi.open_discussion());
        multi.style = Some(crate::team::TeamStyle::OpenDiscussion);
        assert!(multi.open_discussion());
        multi.style = Some(crate::team::TeamStyle::LeadDirects);
        assert!(!multi.open_discussion());
        multi.style = None;
        let mut value = serde_json::to_value(&multi).unwrap();
        value.as_object_mut().unwrap().remove("roles");
        let old: MultiSession = serde_json::from_value(value).unwrap();
        assert!(old.roles.is_empty());
        assert_eq!(old.style, None);
        assert_eq!(old.leader(), None);
    }

    #[test]
    fn land_tags_parse_names_skip_code_and_match_close_handles() {
        let handles: Vec<String> = ["builder-1", "builder-2", "reviewer-1"]
            .map(String::from)
            .to_vec();
        for (text, expected) in [
            ("<land>@builder-1</land>", vec!["builder-1"]),
            (
                "<land>@builder-1, @builder-2</land>",
                vec!["builder-1", "builder-2"],
            ),
            (
                "<LAND>@builder-2</LAND>\n<land>@builder-1</land>",
                vec!["builder-2", "builder-1"],
            ),
            (
                "<land>@ghost, @builder-1, @builder-1</land>",
                vec!["builder-1"],
            ),
            ("<land>@builder</land>", vec![]),
            ("<land>@review</land>", vec!["reviewer-1"]),
            (
                "`<land>@builder-1</land>`\n```\n<land>@builder-2</land>\n```",
                vec![],
            ),
            ("<land>@builder-1</land", vec![]),
            (
                "<broadcast to=\"@builder-1\">I will write <land>@builder-1</land> later</broadcast>\n\
                 <land>@builder-2</land>",
                vec!["builder-2"],
            ),
            (
                "Do not write <land> yet, review first.\n<land>@builder-2</land>",
                vec![],
            ),
        ] {
            assert_eq!(extract_lands(text, &handles), expected, "{text}");
        }
        assert_eq!(
            extract_land_tags("Before <land>@a, @b</land> after"),
            [vec!["a".to_string(), "b".to_string()]]
        );
        assert!(extract_lands("Use `<land>@builder-1</land>`.", &handles).is_empty());
        assert!(extract_lands("```\n<land>@builder-1</land>\n```", &handles).is_empty());
    }

    #[test]
    fn land_tags_format_as_a_landing_line_and_keep_code_untouched() {
        assert_eq!(
            format_land_tags("Working.\n<land>@builder-1</land>"),
            "Working.\nLanding @builder-1's work"
        );
        assert_eq!(
            format_land_tags("<land>@a, @b</land> done"),
            "Landing @a, @b's work done"
        );
        assert_eq!(
            format_land_tags("Use `<land>@a</land>` and\n```\n<land>@b</land>\n```"),
            "Use `<land>@a</land>` and\n```\n<land>@b</land>\n```"
        );
        assert_eq!(
            format_land_tags("before <land></land> after"),
            "before  after"
        );
    }

    #[test]
    fn steered_broadcast_tags_inside_code_stay_ignored() {
        assert!(
            extract_broadcasts(r#"Use `<broadcast to="@flash" steer="true">x</broadcast>`."#)
                .is_empty()
        );
        let fenced = "```xml\n<broadcast to=\"@flash\" steer=\"true\">x</broadcast>\n```";
        assert!(extract_broadcasts(fenced).is_empty());
        let segs = split_broadcast_segments(
            "Before\n<broadcast to=\"@flash\" steer=\"true\">steer</broadcast>\nAfter",
        );
        assert_eq!(
            segs,
            [
                TextSegment::Plain("Before".into()),
                TextSegment::Broadcast {
                    targets: vec!["flash".into()],
                    content: "steer".into(),
                    steer: true,
                },
                TextSegment::Plain("After".into()),
            ]
        );
    }
}
