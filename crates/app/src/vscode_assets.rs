//! Loads VS Code's own visual assets from the local VS Code install:
//! - codicons (UI icons) from `out/media/codicon.ttf`
//! - the Seti file icon theme (`theme-seti`: seti.woff + vs-seti-icon-theme.json)
//! - language ids / names from built-in extensions' `contributes.languages`
//!
//! Nothing is bundled; if VS Code isn't installed, icons fall back to text.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{App, Global, Hsla, SharedString};
use gpui_component::Colorize as _;
use serde_json::Value;

/// VS Code's `resources/app`; a path that doesn't exist when it isn't installed.
fn app_dir() -> PathBuf {
    crate::config::vscode_app_dir().unwrap_or_else(|| PathBuf::from("/nonexistent/vscode"))
}

#[derive(Default)]
pub struct Assets {
    codicon_family: Option<SharedString>,
    codicons: HashMap<String, char>,
    seti_family: Option<SharedString>,
    seti: Option<SetiTheme>,
    /// lowercase extension (without dot) -> language id
    lang_by_ext: HashMap<String, String>,
    /// lowercase file name -> language id
    lang_by_name: HashMap<String, String>,
    /// language id -> display name ("Rust")
    lang_alias: HashMap<String, String>,
}

impl Global for Assets {}

struct SetiTheme {
    defs: HashMap<String, (char, Option<Hsla>)>,
    file: String,
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    language_ids: HashMap<String, String>,
}

/// An icon glyph plus the font it lives in.
#[derive(Clone)]
pub struct Glyph {
    pub ch: char,
    pub family: SharedString,
    pub color: Option<Hsla>,
}

/// Bundled copies (see assets/NOTICE.md) used when VS Code isn't installed.
const BUNDLED_CODICON_TTF: &[u8] = include_bytes!("../assets/codicon.ttf");
const BUNDLED_CODICON_MAP: &str = include_str!("../assets/codicons.json");
const BUNDLED_SETI_TTF: &[u8] = include_bytes!("../assets/seti.ttf");
const BUNDLED_SETI_THEME: &str = include_str!("../assets/vs-seti-icon-theme.json");
const BUNDLED_LANGUAGES: &str = include_str!("../assets/languages.json");

pub fn load(cx: &mut App) {
    let app = app_dir();
    let live = std::env::var_os("FERRUM_NO_VSCODE").is_none()
        && app.join("out/media/codicon.ttf").exists();
    let mut assets = Assets::default();

    let (codicon_ttf, codicons) = if live {
        (
            std::fs::read(app.join("out/media/codicon.ttf")).unwrap_or_default(),
            codicon_names(&app.join("out/vs/workbench/workbench.desktop.main.js")),
        )
    } else {
        let map: HashMap<String, u32> =
            serde_json::from_str(BUNDLED_CODICON_MAP).unwrap_or_default();
        (
            BUNDLED_CODICON_TTF.to_vec(),
            map.into_iter()
                .filter_map(|(k, v)| Some((k, char::from_u32(v)?)))
                .collect(),
        )
    };
    let codicon_ttf = ensure_m_glyph(codicon_ttf);
    if let Some(family) = font_family(&codicon_ttf)
        && cx
            .text_system()
            .add_fonts(vec![Cow::Owned(codicon_ttf)])
            .is_ok()
    {
        assets.codicon_family = Some(family.into());
        assets.codicons = codicons;
    }

    let seti_dir = app.join("extensions/theme-seti/icons");
    let (seti_ttf, seti_json) = if live {
        (
            std::fs::read(seti_dir.join("seti.woff"))
                .ok()
                .and_then(|w| woff_to_ttf(&w))
                .unwrap_or_default(),
            std::fs::read_to_string(seti_dir.join("vs-seti-icon-theme.json")).unwrap_or_default(),
        )
    } else {
        (BUNDLED_SETI_TTF.to_vec(), BUNDLED_SETI_THEME.to_string())
    };
    let seti_ttf = ensure_m_glyph(seti_ttf);
    if let Some(family) = font_family(&seti_ttf)
        && cx
            .text_system()
            .add_fonts(vec![Cow::Owned(seti_ttf)])
            .is_ok()
    {
        assets.seti_family = Some(family.into());
        assets.seti = parse_seti(&seti_json);
    }

    if live {
        load_languages(&app.join("extensions"), &mut assets);
        if let Some(home) = std::env::var_os("HOME") {
            load_languages(&PathBuf::from(home).join(".vscode/extensions"), &mut assets);
        }
    } else if let Ok(l) = serde_json::from_str::<Languages>(BUNDLED_LANGUAGES) {
        assets.lang_by_ext = l.by_ext;
        assets.lang_by_name = l.by_name;
        assets.lang_alias = l.alias;
    }
    if std::env::var_os("FERRUM_DEBUG_FONTS").is_some() {
        let ts = cx.text_system().clone();
        let names = ts.all_font_names();
        eprintln!(
            "[fonts] matching names: {:?}",
            names
                .iter()
                .filter(|n| {
                    let l = n.to_lowercase();
                    l.contains("codicon") || l.contains("seti")
                })
                .collect::<Vec<_>>()
        );
        for (fam, ch) in [
            (
                assets.codicon_family.clone(),
                assets.codicons.get("chevron-right").copied(),
            ),
            (assets.seti_family.clone(), Some('\u{E082}')),
        ] {
            if let (Some(fam), Some(ch)) = (fam, ch) {
                let id = ts.resolve_font(&gpui::font(fam.clone()));
                eprintln!(
                    "[fonts] family {fam:?} -> {:?}; advance U+{:04X} = {:?}",
                    ts.get_font_for_id(id).map(|f| f.family),
                    ch as u32,
                    ts.advance(id, gpui::px(16.), ch)
                );
            }
        }
    }
    eprintln!(
        "[assets] {}: codicons {}, seti {}, languages {}",
        if live { "VS Code" } else { "bundled" },
        assets.codicons.len(),
        assets.seti.as_ref().map_or(0, |s| s.defs.len()),
        assets.lang_alias.len()
    );
    cx.set_global(assets);
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Languages {
    by_ext: HashMap<String, String>,
    by_name: HashMap<String, String>,
    alias: HashMap<String, String>,
}

/// Writes the redistributable fallback assets from the local VS Code install
/// into `dir` (run: `ferrum --export-assets crates/app/assets`).
pub fn export_bundled(dir: &Path) -> anyhow::Result<()> {
    let app = app_dir();
    std::fs::create_dir_all(dir)?;
    std::fs::copy(app.join("out/media/codicon.ttf"), dir.join("codicon.ttf"))?;
    let map: HashMap<String, u32> =
        codicon_names(&app.join("out/vs/workbench/workbench.desktop.main.js"))
            .into_iter()
            .map(|(k, c)| (k, c as u32))
            .collect();
    std::fs::write(dir.join("codicons.json"), serde_json::to_string(&map)?)?;

    let seti_dir = app.join("extensions/theme-seti/icons");
    let ttf = woff_to_ttf(&std::fs::read(seti_dir.join("seti.woff"))?)
        .ok_or_else(|| anyhow::anyhow!("bad woff"))?;
    std::fs::write(dir.join("seti.ttf"), ttf)?;
    std::fs::copy(
        seti_dir.join("vs-seti-icon-theme.json"),
        dir.join("vs-seti-icon-theme.json"),
    )?;

    // Built-in languages only (user extensions may not be redistributable).
    let mut a = Assets::default();
    load_languages(&app.join("extensions"), &mut a);
    let langs = Languages {
        by_ext: a.lang_by_ext,
        by_name: a.lang_by_name,
        alias: a.lang_alias,
    };
    std::fs::write(dir.join("languages.json"), serde_json::to_string(&langs)?)?;

    let theme = crate::vscode_theme::snapshot_for_theme("Dark Modern")?;
    std::fs::write(
        dir.join("theme-dark-modern.json"),
        serde_json::to_string_pretty(&theme)?,
    )?;
    Ok(())
}

pub fn assets(cx: &App) -> &Assets {
    static EMPTY: std::sync::OnceLock<Assets> = std::sync::OnceLock::new();
    cx.try_global::<Assets>()
        .unwrap_or_else(|| EMPTY.get_or_init(Assets::default))
}

impl Assets {
    /// A codicon by name, e.g. "chevron-right", "git-branch".
    pub fn codicon(&self, name: &str) -> Option<Glyph> {
        Some(Glyph {
            ch: *self.codicons.get(name)?,
            family: self.codicon_family.clone()?,
            color: None,
        })
    }

    /// Seti icon for a file, resolved like VS Code: file name, then the
    /// longest matching extension, then language id, then the default.
    pub fn file_icon(&self, path: &Path) -> Option<Glyph> {
        let seti = self.seti.as_ref()?;
        let family = self.seti_family.clone()?;
        let name = path.file_name()?.to_string_lossy().to_lowercase();

        let mut key = seti.file_names.get(&name);
        if key.is_none() {
            // "a.d.ts" -> try "d.ts", then "ts"
            let mut rest = name.as_str();
            while let Some(i) = rest.find('.') {
                rest = &rest[i + 1..];
                if let Some(k) = seti.file_extensions.get(rest) {
                    key = Some(k);
                    break;
                }
            }
        }
        if key.is_none() {
            key = self
                .language_id(path)
                .and_then(|id| seti.language_ids.get(&id));
        }
        let key = key.unwrap_or(&seti.file);
        let (ch, color) = seti.defs.get(key).or_else(|| seti.defs.get(&seti.file))?;
        Some(Glyph {
            ch: *ch,
            family,
            color: *color,
        })
    }

    pub fn language_id(&self, path: &Path) -> Option<String> {
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        if let Some(id) = self.lang_by_name.get(&name) {
            return Some(id.clone());
        }
        let mut rest = name.as_str();
        while let Some(i) = rest.find('.') {
            rest = &rest[i + 1..];
            if let Some(id) = self.lang_by_ext.get(rest) {
                return Some(id.clone());
            }
        }
        None
    }

    /// Status bar language name, e.g. "Rust", "Plain Text".
    pub fn language_name(&self, path: &Path) -> String {
        self.language_id(path)
            .map(|id| self.lang_alias.get(&id).cloned().unwrap_or(id))
            .unwrap_or_else(|| "Plain Text".into())
    }
}

fn parse_seti(text: &str) -> Option<SetiTheme> {
    let json: Value = serde_json::from_str(text).ok()?;
    let mut defs = HashMap::new();
    for (k, v) in json.get("iconDefinitions")?.as_object()? {
        // "\\E001" -> U+E001
        let ch = v
            .get("fontCharacter")
            .and_then(Value::as_str)
            .and_then(|s| u32::from_str_radix(s.trim_start_matches('\\'), 16).ok())
            .and_then(char::from_u32);
        let color = v
            .get("fontColor")
            .and_then(Value::as_str)
            .and_then(|c| Hsla::parse_hex(c).ok());
        if let Some(ch) = ch {
            defs.insert(k.clone(), (ch, color));
        }
    }
    let map = |key: &str| -> HashMap<String, String> {
        json.get(key)
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(SetiTheme {
        defs,
        file: json
            .get("file")
            .and_then(Value::as_str)
            .unwrap_or("_default")
            .to_string(),
        file_extensions: map("fileExtensions"),
        file_names: map("fileNames"),
        language_ids: map("languageIds"),
    })
}

fn load_languages(ext_root: &Path, assets: &mut Assets) {
    let Ok(dirs) = std::fs::read_dir(ext_root) else {
        return;
    };
    for dir in dirs.flatten() {
        let Ok(text) = std::fs::read_to_string(dir.path().join("package.json")) else {
            continue;
        };
        let Ok(pkg) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(langs) = pkg
            .pointer("/contributes/languages")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for l in langs {
            let Some(id) = l.get("id").and_then(Value::as_str) else {
                continue;
            };
            for e in l
                .get("extensions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                assets
                    .lang_by_ext
                    .entry(e.trim_start_matches('.').to_lowercase())
                    .or_insert_with(|| id.to_string());
            }
            for f in l
                .get("filenames")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                assets
                    .lang_by_name
                    .entry(f.to_lowercase())
                    .or_insert_with(|| id.to_string());
            }
            if let Some(alias) = l
                .get("aliases")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
            {
                assets
                    .lang_alias
                    .entry(id.to_string())
                    .or_insert_with(|| alias.to_string());
            }
        }
    }
}

/// Codicon name -> codepoint. The font has no glyph names; VS Code registers
/// them in its bundle as `<fn>("chevron-right",60086)`. The scan result is
/// cached per bundle size+mtime, so it only runs after a VS Code update.
fn codicon_names(bundle: &Path) -> HashMap<String, char> {
    let Ok(meta) = std::fs::metadata(bundle) else {
        return HashMap::new();
    };
    let stamp = format!(
        "{}-{}",
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs())
    );
    let cache = crate::config::cache_dir().map(|d| d.join("codicons.json"));
    if let Some(cached) = cache.as_ref().and_then(|c| std::fs::read_to_string(c).ok())
        && let Ok(v) = serde_json::from_str::<Value>(&cached)
        && v.get("stamp").and_then(Value::as_str) == Some(stamp.as_str())
        && let Some(map) = v.get("map").and_then(Value::as_object)
    {
        return map
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), char::from_u32(v.as_u64()? as u32)?)))
            .collect();
    }
    let Ok(js) = std::fs::read(bundle) else {
        return HashMap::new();
    };
    let map = scan_codicons(&js);
    if let Some(cache) = cache {
        let _ = std::fs::create_dir_all(cache.parent().unwrap());
        let json = serde_json::json!({
            "stamp": stamp,
            "map": map.iter().map(|(k, c)| (k.clone(), *c as u32)).collect::<HashMap<_, _>>(),
        });
        let _ = std::fs::write(cache, json.to_string());
    }
    map
}

fn scan_codicons(js: &[u8]) -> HashMap<String, char> {
    let mut map = HashMap::new();
    let mut i = 0;
    while i + 2 < js.len() {
        if js[i] != b'(' || js[i + 1] != b'"' {
            i += 1;
            continue;
        }
        let name_start = i + 2;
        let mut j = name_start;
        while j < js.len()
            && (js[j].is_ascii_lowercase() || js[j].is_ascii_digit() || js[j] == b'-')
        {
            j += 1;
        }
        if j > name_start && js.get(j..j + 2) == Some(b"\",") {
            let num_start = j + 2;
            let mut k = num_start;
            // minifiers may write 60000 as "6e4"
            while k < js.len() && (js[k].is_ascii_digit() || js[k] == b'e') {
                k += 1;
            }
            if k > num_start && js.get(k) == Some(&b')') {
                let cp: u32 = std::str::from_utf8(&js[num_start..k])
                    .ok()
                    .and_then(|n| n.parse::<f64>().ok())
                    .map_or(0, |f| f as u32);
                // codicons live in the Private Use Area
                if (0xE000..=0xF8FF).contains(&cp)
                    && let (Ok(name), Some(ch)) =
                        (std::str::from_utf8(&js[name_start..j]), char::from_u32(cp))
                {
                    map.entry(name.to_string()).or_insert(ch);
                }
            }
        }
        i = j.max(i + 1);
    }
    map
}

fn font_family(data: &[u8]) -> Option<String> {
    family_of(&ttf_parser::Face::parse(data, 0).ok()?)
}

fn family_of(face: &ttf_parser::Face) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == ttf_parser::name_id::FAMILY)
        .find_map(|n| n.to_string())
}

/// WOFF 1.0 -> plain sfnt (TTF/OTF): inflate each table and rebuild the header.
fn woff_to_ttf(woff: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(woff.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_be_bytes(woff.get(o..o + 4)?.try_into().ok()?));
    if woff.get(0..4)? != b"wOFF" {
        return None;
    }
    let flavor = u32_at(4)?;
    let num_tables = u16_at(12)? as usize;
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let e = 44 + i * 20;
        let tag: [u8; 4] = woff.get(e..e + 4)?.try_into().ok()?;
        let offset = u32_at(e + 4)? as usize;
        let comp_len = u32_at(e + 8)? as usize;
        let orig_len = u32_at(e + 12)? as usize;
        let raw = woff.get(offset..offset + comp_len)?;
        let data = if comp_len < orig_len {
            miniz_oxide::inflate::decompress_to_vec_zlib(raw).ok()?
        } else {
            raw.to_vec()
        };
        tables.push((tag, data));
    }
    Some(build_sfnt(flavor, &tables))
}

type SfntTable = ([u8; 4], Vec<u8>);

/// Tables of a plain sfnt font.
fn sfnt_tables(data: &[u8]) -> Option<(u32, Vec<SfntTable>)> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(data.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_be_bytes(data.get(o..o + 4)?.try_into().ok()?));
    let flavor = u32_at(0)?;
    let n = u16_at(4)? as usize;
    let mut tables = Vec::with_capacity(n);
    for i in 0..n {
        let e = 12 + i * 16;
        let tag: [u8; 4] = data.get(e..e + 4)?.try_into().ok()?;
        let off = u32_at(e + 8)? as usize;
        let len = u32_at(e + 12)? as usize;
        tables.push((tag, data.get(off..off + len)?.to_vec()));
    }
    Some((flavor, tables))
}

fn table_checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |acc, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        acc.wrapping_add(u32::from_be_bytes(w))
    })
}

fn build_sfnt(flavor: u32, tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut tables: Vec<&([u8; 4], Vec<u8>)> = tables.iter().collect();
    tables.sort_by_key(|t| t.0); // directory must be sorted by tag
    let num_tables = tables.len();
    let mut out = Vec::new();
    let pow2 = (num_tables as u32).checked_ilog2().unwrap_or(0);
    let search_range = (1u16 << pow2) * 16;
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&(pow2 as u16).to_be_bytes());
    out.extend_from_slice(&((num_tables as u16) * 16 - search_range).to_be_bytes());
    let mut offset = 12 + 16 * num_tables;
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&table_checksum(data).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

/// gpui (macOS) refuses fonts without an 'm' glyph, which icon fonts lack.
/// Rebuild `cmap` with an extra 'm' -> existing glyph mapping; icons unchanged.
fn ensure_m_glyph(data: Vec<u8>) -> Vec<u8> {
    let pairs: Vec<(u32, u16)> = {
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else {
            return data;
        };
        if face.glyph_index('m').is_some() {
            return data;
        }
        let mut map = std::collections::BTreeMap::new();
        if let Some(cmap) = face.tables().cmap {
            for sub in cmap.subtables {
                if !sub.is_unicode() {
                    continue;
                }
                sub.codepoints(|cp| {
                    if let Some(g) = sub.glyph_index(cp) {
                        map.entry(cp).or_insert(g.0);
                    }
                });
            }
        }
        let Some(&first_gid) = map.values().next() else {
            return data;
        };
        map.insert('m' as u32, first_gid);
        map.into_iter().filter(|(cp, _)| *cp < 0xFFFF).collect()
    };
    let Some((flavor, mut tables)) = sfnt_tables(&data) else {
        return data;
    };
    let cmap = cmap_format4(&pairs);
    match tables.iter_mut().find(|t| &t.0 == b"cmap") {
        Some(t) => t.1 = cmap,
        None => tables.push((*b"cmap", cmap)),
    }
    build_sfnt(flavor, &tables)
}

/// A cmap table with one (3,1) format-4 subtable.
fn cmap_format4(pairs: &[(u32, u16)]) -> Vec<u8> {
    // segments of consecutive codepoints with a constant glyph delta
    let mut segs: Vec<(u16, u16, u16)> = Vec::new(); // (start, end, delta)
    for &(cp, gid) in pairs {
        let cp = cp as u16;
        let delta = gid.wrapping_sub(cp);
        match segs.last_mut() {
            Some(s) if s.1.wrapping_add(1) == cp && s.2 == delta => s.1 = cp,
            _ => segs.push((cp, cp, delta)),
        }
    }
    segs.push((0xFFFF, 0xFFFF, 1));
    let n = segs.len() as u16;
    let pow2 = (n as u32).ilog2();
    let search_range = 2 * (1u16 << pow2);
    let mut sub = Vec::new();
    let w = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_be_bytes());
    w(&mut sub, 4);
    w(&mut sub, 0); // length, patched below
    w(&mut sub, 0);
    w(&mut sub, n * 2);
    w(&mut sub, search_range);
    w(&mut sub, pow2 as u16);
    w(&mut sub, n * 2 - search_range);
    for s in &segs {
        w(&mut sub, s.1);
    }
    w(&mut sub, 0);
    for s in &segs {
        w(&mut sub, s.0);
    }
    for s in &segs {
        w(&mut sub, s.2);
    }
    for _ in &segs {
        w(&mut sub, 0);
    }
    let len = sub.len() as u16;
    sub[2..4].copy_from_slice(&len.to_be_bytes());

    let mut out = Vec::new();
    w(&mut out, 0); // version
    w(&mut out, 1); // numTables
    w(&mut out, 3); // platform: Windows
    w(&mut out, 1); // encoding: Unicode BMP
    out.extend_from_slice(&12u32.to_be_bytes());
    out.extend_from_slice(&sub);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patched_icon_font_keeps_glyphs_and_gains_m() {
        let ttf = BUNDLED_CODICON_TTF.to_vec();
        let before = ttf_parser::Face::parse(&ttf, 0)
            .unwrap()
            .glyph_index('\u{EAB6}');
        assert!(before.is_some());
        let patched = ensure_m_glyph(ttf);
        let face = ttf_parser::Face::parse(&patched, 0).unwrap();
        assert!(face.glyph_index('m').is_some());
        assert_eq!(face.glyph_index('\u{EAB6}'), before);
        let seti = ensure_m_glyph(BUNDLED_SETI_TTF.to_vec());
        let face = ttf_parser::Face::parse(&seti, 0).unwrap();
        assert!(face.glyph_index('m').is_some() && face.glyph_index('\u{E082}').is_some());
    }

    #[test]
    #[ignore] // needs a local VS Code install
    fn loads_vscode_assets() {
        let app = app_dir();
        let family =
            font_family(&std::fs::read(app.join("out/media/codicon.ttf")).unwrap()).unwrap();
        let map = scan_codicons(
            &std::fs::read(app.join("out/vs/workbench/workbench.desktop.main.js")).unwrap(),
        );
        println!("codicon family={family} glyphs={}", map.len());
        for n in [
            "chevron-right",
            "chevron-down",
            "files",
            "source-control",
            "git-branch",
            "error",
            "warning",
            "bell",
            "search",
            "ellipsis",
            "close",
            "add",
            "history",
            "check",
        ] {
            println!(
                "  {n}: {:?}",
                map.get(n).map(|c| format!("U+{:04X}", *c as u32))
            );
        }
        let ttf =
            woff_to_ttf(&std::fs::read(app.join("extensions/theme-seti/icons/seti.woff")).unwrap())
                .unwrap();
        println!(
            "seti family={:?} ttf bytes={}",
            font_family(&ttf),
            ttf.len()
        );
        let seti = parse_seti(
            &std::fs::read_to_string(
                app.join("extensions/theme-seti/icons/vs-seti-icon-theme.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let mut a = Assets {
            seti: Some(seti),
            seti_family: Some("seti".into()),
            ..Default::default()
        };
        load_languages(&app.join("extensions"), &mut a);
        for f in [
            "main.rs",
            "Dockerfile",
            "go.mod",
            "x.d.ts",
            "README.md",
            "service.hcl",
            "Makefile",
            ".gitignore",
            "a.unknownext",
        ] {
            let g = a.file_icon(Path::new(f)).unwrap();
            println!(
                "  {f}: U+{:04X} {:?} lang={}",
                g.ch as u32,
                g.color.map(|c| c.to_hex()),
                a.language_name(Path::new(f))
            );
        }
    }
}
