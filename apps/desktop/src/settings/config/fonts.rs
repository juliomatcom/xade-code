//! Font definitions and families.

use super::*;

/// The family of titles and headings: SemiBold when the UI font is the bundled one.
pub fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// The family of chat messages: the UI font, with a taller row when it is the bundled one.
pub fn chat_family() -> FontFamily {
    FontFamily::Name("chat".into())
}

/// The family of inline code in chat messages: the code font with the rows of chat prose, when
/// both are bundled, so a line holding both has one baseline.
pub fn chat_code_family() -> FontFamily {
    FontFamily::Name("chat_code".into())
}

/// The app's fonts with `family` as the UI font (`None` keeps egui's) and `code` as the
/// monospace one, each bundled or installed. Icons and the extra families are in every result,
/// so a family that cannot be loaded still leaves a usable set, returned with the reason.
pub fn font_definitions(family: Option<&str>, code: &str) -> (FontDefinitions, Option<String>) {
    let mut defs = FontDefinitions::default();
    // Phosphor's strokes are 1/16 em, so whole pixels at 16 pt on a 2x screen (32 px per em) and
    // at 16 px on a 1x one: scale the icons so the default text size lands on that grid.
    let mut icons = FontData::from_static(ICON_FONT_DATA);
    icons.tweak.scale = 16.0 / DEFAULT_FONT_SIZE;
    // egui puts every face on the baseline of the first one: lower the icons to center them.
    icons.tweak.y_offset_factor = 0.12;
    add_text_font(&mut defs, ICON_FONT, icons);
    add_text_font(&mut defs, MONO_FONT, FontData::from_static(MONO_FONT_DATA));
    // The installed fonts, scanned only when a family is not bundled.
    let mut installed = None;
    let mut errors = Vec::new();
    let mut load = |defs: &mut FontDefinitions, key: &str, family: &str| {
        load_family(defs, &mut installed, family)
            .map_err(|e| errors.push(format!("{key}: {e}")))
            .ok()
    };
    let primary = family.and_then(|f| load(&mut defs, "font_family", f));
    let code = load(&mut defs, "code_font_family", code).unwrap_or_else(|| MONO_FONT.to_string());
    let mut egui_family = |family| defs.families.remove(&family).unwrap_or_default();
    let egui_text = egui_family(FontFamily::Proportional);
    let egui_code = egui_family(FontFamily::Monospace);
    let text = chain(primary.as_deref(), &egui_text);
    let (mut semibold, mut chat) = (text.clone(), text.clone());
    let mut chat_code = chain(Some(&code), &egui_code);
    if primary.as_deref() == Some(BUNDLED_FONT) {
        add_text_font(
            &mut defs,
            SEMIBOLD_FONT,
            FontData::from_static(INTER_SEMIBOLD_DATA),
        );
        semibold = chain(Some(SEMIBOLD_FONT), &egui_text);
        if let Some(data) = with_row_height(INTER_DATA, CHAT_ROW_EM) {
            let ascent = ascent_em(&data);
            add_text_font(&mut defs, CHAT_FONT, FontData::from_owned(data));
            chat = chain(Some(CHAT_FONT), &egui_text);
            // Inline code is 1 pt smaller than the prose: scale its metrics so that, at that size,
            // its ascent and row equal the prose's. `egui_commonmark` aligns the spans of a line
            // by top, center or bottom, and equal rows make all three the same baseline.
            if code == MONO_FONT {
                let scale = DEFAULT_FONT_SIZE / (DEFAULT_FONT_SIZE - 1.0);
                let ascent = ascent.map(|em| em * scale);
                let mono = ascent.and_then(|ascent| {
                    with_vertical_metrics(MONO_FONT_DATA, ascent, CHAT_ROW_EM * scale)
                });
                if let Some(mono) = mono {
                    add_text_font(&mut defs, CHAT_CODE_FONT, FontData::from_owned(mono));
                    chat_code = chain(Some(CHAT_CODE_FONT), &egui_code);
                }
            }
        }
    }
    defs.families
        .insert(FontFamily::Monospace, chain(Some(&code), &egui_code));
    defs.families.insert(FontFamily::Proportional, text);
    defs.families.insert(semibold_family(), semibold);
    defs.families.insert(chat_family(), chat);
    defs.families.insert(chat_code_family(), chat_code);
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    (defs, error)
}

/// The name `with_cjk` lists the system CJK font under.
const CJK_FONT: &str = "Xade CJK";
/// Traditional Chinese families, best first: macOS, Windows, then Linux.
const CJK_FAMILIES: &[&str] = &[
    "PingFang TC",
    "Heiti TC",
    "STHeiti",
    "Microsoft JhengHei",
    "PMingLiU",
    "Noto Sans CJK TC",
    "Noto Sans TC",
    "Source Han Sans TC",
    "WenQuanYi Zen Hei",
];

/// An installed Traditional Chinese font, for a locale the bundled fonts cannot draw. Scans the
/// system fonts, so it is slow: call it off the UI thread. `None` when none is installed.
pub fn cjk_font() -> Option<Arc<FontData>> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let id = CJK_FAMILIES.iter().find_map(|family| {
        db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            ..Default::default()
        })
    })?;
    let (bytes, index) = db.with_face_data(id, |data, index| (data.to_vec(), index))?;
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    tracing::info!(face = ?db.face(id).map(|f| &f.post_script_name), "CJK font resolved");
    Some(Arc::new(data))
}

/// `defs` with `cjk` last in every family, so it draws only what the others lack.
pub fn with_cjk(mut defs: FontDefinitions, cjk: Option<&Arc<FontData>>) -> FontDefinitions {
    if let Some(data) = cjk {
        defs.font_data.insert(CJK_FONT.to_string(), data.clone());
        for fonts in defs.families.values_mut() {
            fonts.push(CJK_FONT.to_string());
        }
    }
    defs
}

/// The fonts of a family: `first` (else the first of `base`), whose metrics make the rows, then
/// the icons, JetBrains Mono for the symbols a font lacks, and the rest of `base`.
pub(super) fn chain(first: Option<&str>, base: &[String]) -> Vec<String> {
    let mut rest = base.iter().map(String::as_str);
    let first = first.or_else(|| rest.next());
    let mut out: Vec<String> = Vec::new();
    for name in first.into_iter().chain([ICON_FONT, MONO_FONT]).chain(rest) {
        if !out.iter().any(|have| have == name) {
            out.push(name.to_string());
        }
    }
    out
}

pub(super) fn add_font(defs: &mut FontDefinitions, name: &str, data: FontData) {
    defs.font_data
        .insert(name.to_string(), std::sync::Arc::new(data));
}

/// Adds a text font with horizontal + vertical pixel-grid hinting so stems stay crisp.
pub(super) fn add_text_font(defs: &mut FontDefinitions, name: &str, mut data: FontData) {
    use egui::epaint::text::{HintingTarget, SmoothHinting};
    data.tweak.hinting_target = HintingTarget::Smooth(SmoothHinting {
        light: false,
        symmetric_rendering: false,
        preserve_linear_metrics: false,
    });
    add_font(defs, name, data);
}

/// Adds `family`'s data to `defs` and returns the name it is listed under.
pub(super) fn load_family(
    defs: &mut FontDefinitions,
    installed: &mut Option<fontdb::Database>,
    family: &str,
) -> Result<String, String> {
    if family.eq_ignore_ascii_case(BUNDLED_FONT) {
        add_text_font(defs, BUNDLED_FONT, FontData::from_static(INTER_DATA));
        return Ok(BUNDLED_FONT.to_string());
    }
    if family.eq_ignore_ascii_case(MONO_FONT) {
        return Ok(MONO_FONT.to_string());
    }
    let db = installed.get_or_insert_with(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db
    });
    let name = canonical_family(db, family).unwrap_or_else(|| family.to_string());
    let query = fontdb::Query {
        families: &[fontdb::Family::Name(&name)],
        ..Default::default()
    };
    let id = db
        .query(&query)
        .ok_or_else(|| format!("font \"{family}\" is not installed"))?;
    let (bytes, index) = db
        .with_face_data(id, |data, index| (data.to_vec(), index))
        .ok_or_else(|| format!("font \"{family}\" could not be read"))?;
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    tracing::info!(family, "font resolved");
    add_text_font(defs, family, data);
    Ok(family.to_string())
}

/// Where a TrueType font keeps the vertical metrics egui reads: `hhea`, then the typographic
/// ones of `OS/2`, each as the offsets of (ascender, descender, line gap).
const METRIC_TABLES: [(&[u8; 4], usize, usize, usize); 2] =
    [(b"hhea", 4, 6, 8), (b"OS/2", 68, 70, 72)];

/// The offset of table `tag` in the TrueType font `data`.
fn table_at(data: &[u8], tag: &[u8]) -> Option<usize> {
    let count = u16::from_be_bytes(data.get(4..6)?.try_into().ok()?);
    (0..usize::from(count)).find_map(|i| {
        let record = data.get(12 + 16 * i..28 + 16 * i)?;
        let offset = u32::from_be_bytes(record.get(8..12)?.try_into().ok()?);
        (record.get(..4)? == tag).then_some(offset as usize)
    })
}

fn font_word(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn font_signed(data: &[u8], at: usize) -> Option<i32> {
    font_word(data, at).map(|v| i32::from(v as i16))
}

/// The font's units per em.
fn units_per_em(data: &[u8]) -> Option<f32> {
    Some(f32::from(font_word(data, table_at(data, b"head")? + 18)?))
}

/// The ascender of `data` in ems.
fn ascent_em(data: &[u8]) -> Option<f32> {
    let at = table_at(data, b"hhea")?;
    Some(font_signed(data, at + 4)? as f32 / units_per_em(data)?)
}

/// A copy of the TrueType font `data` whose rows are `ems` tall (egui takes the row height from
/// the font alone). The extra height is shared by the ascender and the line gap, so the text
/// sits centered in its row. `None` when the tables are not where a font keeps them.
pub(super) fn with_row_height(data: &[u8], ems: f32) -> Option<Vec<u8>> {
    let row = (units_per_em(data)? * ems).round() as i32;
    let mut out = data.to_vec();
    for (tag, ascender, descender, gap) in METRIC_TABLES {
        let at = table_at(data, tag)?;
        let (asc, desc, line_gap) = (
            font_signed(data, at + ascender)?,
            font_signed(data, at + descender)?,
            font_signed(data, at + gap)?,
        );
        let extra = (row - (asc - desc + line_gap)).max(0);
        write_metric(&mut out, at + ascender, asc + extra / 2)?;
        write_metric(&mut out, at + gap, line_gap + (extra - extra / 2))?;
    }
    Some(out)
}

/// A copy of the TrueType font `data` with its ascender `ascent` ems and its rows `row` ems
/// tall, the descender kept and the line gap making up the rest. `None` when the tables are not
/// where a font keeps them.
pub(super) fn with_vertical_metrics(data: &[u8], ascent: f32, row: f32) -> Option<Vec<u8>> {
    let upem = units_per_em(data)?;
    let (asc, row) = ((upem * ascent).round() as i32, (upem * row).round() as i32);
    let mut out = data.to_vec();
    for (tag, ascender, descender, gap) in METRIC_TABLES {
        let at = table_at(data, tag)?;
        let desc = font_signed(data, at + descender)?;
        write_metric(&mut out, at + ascender, asc)?;
        write_metric(&mut out, at + gap, (row - (asc - desc)).max(0))?;
    }
    Some(out)
}

fn write_metric(out: &mut [u8], at: usize, value: i32) -> Option<()> {
    let bytes = i16::try_from(value).ok()?.to_be_bytes();
    out.get_mut(at..at + 2)?.copy_from_slice(&bytes);
    Some(())
}

/// The database's spelling of `family`, matched ignoring case.
pub(super) fn canonical_family(db: &fontdb::Database, family: &str) -> Option<String> {
    db.faces()
        .flat_map(|f| f.families.iter())
        .find(|(name, _)| name.eq_ignore_ascii_case(family))
        .map(|(name, _)| name.clone())
}
