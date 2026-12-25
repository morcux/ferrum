//! Word and PowerPoint files as Markdown: their content (headings, text,
//! lists, tables, links, images), not the page layout.

mod slides;
mod word;

use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::sync::Arc;

use gpui::Image;
use roxmltree::{Document, Node};
use zip::ZipArchive;

pub use slides::read_pptx;
pub use word::{read_docx, read_legacy};

/// A small archive can unpack into gigabytes: stop long before that.
const MAX_XML: u64 = 64 * 1024 * 1024;
const MAX_IMAGE: u64 = 32 * 1024 * 1024;
const MAX_IMAGES: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub struct Rendered {
    pub text: String,
    /// `text` is HTML, not Markdown.
    pub html: bool,
    /// By the URL the Markdown has for them.
    pub images: HashMap<String, Arc<Image>>,
}

type Archive = ZipArchive<Cursor<Vec<u8>>>;

fn open(path: &Path) -> Result<Archive, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    // an encrypted document is an OLE container, not a zip
    if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
        return Err("The file is protected with a password.".into());
    }
    ZipArchive::new(Cursor::new(bytes)).map_err(|_| "The file is damaged.".to_string())
}

fn read_part(zip: &mut Archive, name: &str, max: u64) -> Option<Vec<u8>> {
    let part = zip.by_name(name).ok()?;
    let mut out = Vec::new();
    part.take(max + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= max).then_some(out)
}

fn read_xml(zip: &mut Archive, name: &str) -> Option<String> {
    String::from_utf8(read_part(zip, name, MAX_XML)?).ok()
}

fn parse(xml: &str) -> Result<Document<'_>, String> {
    Document::parse(xml).map_err(|e| format!("The file is damaged: {e}"))
}

fn is(n: &Node, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| is(c, name))
}

fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

/// `r:id`, `r:embed`: not to be mixed up with a plain `id`.
fn rel_attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes()
        .find(|a| {
            a.name() == name
                && a.namespace()
                    .is_some_and(|ns| ns.ends_with("/relationships"))
        })
        .map(|a| a.value())
}

/// `<w:b/>` is on, `<w:b w:val="0"/>` off.
fn flag(props: Option<Node>, name: &str) -> bool {
    props
        .and_then(|p| child(p, name))
        .is_some_and(|n| !matches!(attr(n, "val"), Some("0" | "false" | "off" | "none")))
}

/// Links of one part: id -> (target, is outside the file).
type Rels = HashMap<String, (String, bool)>;

fn read_rels(zip: &mut Archive, part: &str) -> Rels {
    let (dir, name) = part.rsplit_once('/').unwrap_or(("", part));
    let Some(xml) = read_xml(zip, &format!("{dir}/_rels/{name}.rels")) else {
        return Rels::new();
    };
    let Ok(doc) = parse(&xml) else {
        return Rels::new();
    };
    doc.root_element()
        .children()
        .filter(|n| is(n, "Relationship"))
        .filter_map(|n| {
            let target = attr(n, "Target")?;
            let external = attr(n, "TargetMode") == Some("External");
            let target = if external {
                target.to_string()
            } else {
                join_part(dir, target)
            };
            Some((attr(n, "Id")?.to_string(), (target, external)))
        })
        .collect()
}

/// `../media/image1.png` next to `ppt/slides` -> `ppt/media/image1.png`
fn join_part(dir: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let mut parts: Vec<&str> = dir.split('/').collect();
    for p in target.split('/') {
        match p {
            ".." => {
                parts.pop();
            }
            "." => {}
            _ => parts.push(p),
        }
    }
    parts.join("/")
}

/// Text that must come out as it is.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '$' | '~' | '&'
        ) {
            out.push('\\');
        }
        out.push(match c {
            '\n' | '\r' | '\t' => ' ',
            c => c,
        });
    }
    out
}

/// A line that starts like Markdown's own blocks (`# `, `- `, `1. `, `===`).
fn escape_start(line: &str) -> String {
    let t = line.trim_start();
    if t.starts_with(['#', '-', '+', '=']) {
        return format!("\\{t}");
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && t[digits..].starts_with(['.', ')']) {
        return format!("{}\\{}", &t[..digits], &t[digits..]);
    }
    t.to_string()
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Marks {
    bold: bool,
    italic: bool,
    strike: bool,
}

/// Inline content under construction: neighbours with the same look join, so
/// "Hel" + "lo" in bold is one bold word.
#[derive(Default)]
struct Inline {
    out: String,
    run: String,
    marks: Marks,
}

impl Inline {
    fn text(&mut self, text: &str, marks: Marks) {
        if marks != self.marks && !text.trim().is_empty() {
            self.flush();
            self.marks = marks;
        }
        self.run.push_str(&escape(text));
    }

    /// Markdown that is already formatted.
    fn raw(&mut self, text: &str) {
        self.flush();
        self.out.push_str(text);
    }

    // tags, not `**`: those don't work next to punctuation ("**Note:**text")
    fn flush(&mut self) {
        let run = std::mem::take(&mut self.run);
        let text = run.trim();
        let m = std::mem::take(&mut self.marks);
        if text.is_empty() || m == Marks::default() {
            self.out.push_str(&run);
            return;
        }
        let tags = [(m.bold, "strong"), (m.italic, "em"), (m.strike, "del")];
        let on = || tags.iter().filter(|t| t.0).map(|t| t.1);
        let start = run.len() - run.trim_start().len();
        self.out.push_str(&run[..start]);
        on().for_each(|t| self.out.push_str(&format!("<{t}>")));
        self.out.push_str(text);
        on().rev()
            .for_each(|t| self.out.push_str(&format!("</{t}>")));
        self.out.push_str(&run[start + text.len()..]);
    }

    fn finish(mut self) -> String {
        self.flush();
        self.out.trim().to_string()
    }
}

fn link(text: &str, url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    let web = ["http://", "https://", "mailto:"];
    if text.is_empty() || !web.iter().any(|s| lower.starts_with(s)) {
        return text.to_string();
    }
    let url: String = url
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '<' => "%3C".to_string(),
            '>' => "%3E".to_string(),
            '\\' => "%5C".to_string(),
            ' ' => "%20".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("[{text}](<{url}>)")
}

fn table(rows: Vec<Vec<String>>) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return String::new();
    }
    let line = |r: &[String]| {
        let cells = (0..cols).map(|i| r.get(i).map(String::as_str).unwrap_or(""));
        format!("| {} |", cells.collect::<Vec<_>>().join(" | "))
    };
    let mut out = vec![line(&rows[0]), format!("|{}", " --- |".repeat(cols))];
    out.extend(rows[1..].iter().map(|r| line(r)));
    out.join("\n")
}

/// Images of the file, unpacked when the text mentions them.
struct Media {
    images: HashMap<String, Arc<Image>>,
    bytes: u64,
}

impl Media {
    fn markdown(&mut self, zip: &mut Archive, rels: &Rels, id: Option<&str>) -> Option<String> {
        let (part, external) = rels.get(id?)?;
        if *external {
            return None;
        }
        let url = format!("embedded:{}", part.replace(['<', '>', ' ', '\\'], "_"));
        if !self.images.contains_key(&url) {
            // EMF, WMF: nothing here can draw them
            let format = crate::image_view::format_of(Path::new(part))?;
            let bytes = read_part(zip, part, MAX_IMAGE)?;
            self.bytes += bytes.len() as u64;
            if self.bytes > MAX_IMAGES {
                return None;
            }
            let image = Arc::new(Image::from_bytes(format, bytes));
            self.images.insert(url.clone(), image);
        }
        Some(format!("![](<{url}>)"))
    }
}

/// Blocks joined with an empty line, list items without one.
#[derive(Default)]
struct Blocks {
    out: String,
    in_list: bool,
    /// Depth of the last list item.
    level: usize,
}

impl Blocks {
    fn push(&mut self, block: &str) {
        if block.trim().is_empty() {
            return;
        }
        if !self.out.is_empty() {
            self.out.push_str("\n\n");
        }
        self.out.push_str(block);
        self.in_list = false;
    }

    fn item(&mut self, level: usize, marker: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        // a level can't be skipped: that would be a code block
        let level = if self.in_list {
            level.min(self.level + 1)
        } else {
            0
        };
        if !self.out.is_empty() {
            self.out.push_str(if self.in_list { "\n" } else { "\n\n" });
        }
        self.out.push_str(&" ".repeat(level * 4));
        self.out.push_str(marker);
        self.out.push(' ');
        self.out.push_str(&escape_start(text));
        self.in_list = true;
        self.level = level;
    }
}

/// Nesting deeper than any real document has.
const MAX_DEPTH: usize = 40;

#[cfg(test)]
pub mod tests {
    use std::io::Write as _;

    use super::{escape_start, join_part, link, read_docx, read_pptx};

    pub fn zipped(parts: &[(&str, String)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    const W: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
        xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"";
    const RELS: &str = "xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"";

    pub fn sample_docx() -> Vec<u8> {
        let li = |id: u8, level: u8, text: &str| {
            format!(
                "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"{id}\"/>\
                 </w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"
            )
        };
        let cell = |props: &str, text: &str| {
            format!("<w:tc><w:tcPr>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
        };
        let body = [
            "<w:p><w:pPr><w:pStyle w:val=\"1\"/></w:pPr><w:r><w:t>Договір</w:t></w:r></w:p>".into(),
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Ува</w:t></w:r><w:r><w:rPr><w:b/></w:rPr>\
             <w:t xml:space=\"preserve\">га: </w:t></w:r><w:r><w:t>5 * 3 = $15</w:t></w:r>\
             <w:del><w:r><w:delText>gone</w:delText></w:r></w:del>\
             <w:hyperlink r:id=\"rId1\"><w:r><w:t>сайт</w:t></w:r></w:hyperlink></w:p>"
                .into(),
            li(1, 0, "one"),
            li(1, 1, "nested"),
            li(1, 0, "two"),
            li(2, 2, "bullet"),
            "<w:p><w:r><w:t># not a heading</w:t></w:r></w:p>".into(),
            format!(
                "<w:tbl><w:tr>{}{}</w:tr><w:tr>{}</w:tr></w:tbl>",
                cell("", "a|b"),
                cell("", "c"),
                cell("<w:gridSpan w:val=\"2\"/>", "wide")
            ),
            "<w:p><w:r><w:drawing><a:blip r:embed=\"rId2\"/></w:drawing></w:r></w:p>".into(),
        ]
        .concat();
        zipped(&[
            (
                "word/document.xml",
                format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
            ),
            (
                "word/styles.xml",
                format!(
                    "<w:styles {W}><w:style w:styleId=\"1\"><w:name w:val=\"heading 1\"/></w:style></w:styles>"
                ),
            ),
            (
                "word/numbering.xml",
                format!(
                    "<w:numbering {W}><w:abstractNum w:abstractNumId=\"0\"><w:lvl w:ilvl=\"0\">\
                 <w:numFmt w:val=\"decimal\"/></w:lvl><w:lvl w:ilvl=\"1\"><w:numFmt w:val=\"bullet\"/>\
                 </w:lvl></w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>\
                 </w:numbering>"
                ),
            ),
            (
                "word/_rels/document.xml.rels",
                format!(
                    "<Relationships {RELS}><Relationship Id=\"rId1\" Target=\"https://example.com/a b\" \
                 TargetMode=\"External\"/><Relationship Id=\"rId2\" Target=\"media/image1.png\"/>\
                 </Relationships>"
                ),
            ),
            ("word/media/image1.png", "png".into()),
        ])
    }

    #[test]
    fn word() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.docx");
        std::fs::write(&p, sample_docx()).unwrap();
        let r = read_docx(&p).unwrap();
        let expected = "# Договір\n\n\
            <strong>Увага:</strong> 5 \\* 3 = \\$15[сайт](<https://example.com/a%20b>)\n\n\
            1. one\n    - nested\n2. two\n    - bullet\n\n\
            \\# not a heading\n\n\
            | a\\|b | c |\n| --- | --- |\n| wide |  |\n\n\
            ![](<embedded:word/media/image1.png>)";
        assert_eq!(r.text, expected);
        assert!(r.images.contains_key("embedded:word/media/image1.png"));

        std::fs::write(&p, [0xd0, 0xcf, 0x11, 0xe0, 0]).unwrap();
        assert!(read_docx(&p).err().unwrap().contains("password"));
        std::fs::write(&p, "text").unwrap();
        assert!(read_docx(&p).is_err());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn rich_text() {
        use super::read_legacy;

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.rtf");
        std::fs::write(&p, r"{\rtf1\ansi Hello {\b bold} world\par Next}").unwrap();
        let html = read_legacy(&p).unwrap().text;
        assert!(html.contains("<b>bold</b>") && html.contains("Next"));
        assert!(!html.contains("<style"));
        assert!(read_legacy(&dir.path().join("missing.doc")).is_err());
    }

    #[test]
    fn slides() {
        let ns = "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
            xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";
        let shape = |ph: &str, paras: &str| {
            format!(
                "<p:sp><p:nvSpPr><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:txBody>{paras}</p:txBody></p:sp>"
            )
        };
        let slide = [
            shape(
                "<p:ph type=\"title\"/>",
                "<a:p><a:r><a:t>План</a:t></a:r></a:p>",
            ),
            shape(
                "<p:ph idx=\"1\"/>",
                "<a:p><a:r><a:t>one</a:t></a:r></a:p>\
                 <a:p><a:pPr lvl=\"1\"/><a:r><a:rPr b=\"1\"/><a:t>deep</a:t></a:r></a:p>",
            ),
            shape(
                "<p:ph type=\"sldNum\"/>",
                "<a:p><a:r><a:t>7</a:t></a:r></a:p>",
            ),
            shape("", "<a:p><a:r><a:t>box</a:t></a:r></a:p>"),
        ]
        .concat();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.pptx");
        let parts = [
            (
                "ppt/presentation.xml",
                format!(
                    "<p:presentation {ns}><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId9\"/></p:sldIdLst>\
                 </p:presentation>"
                ),
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                format!(
                    "<Relationships {RELS}><Relationship Id=\"rId9\" Target=\"slides/slide1.xml\"/></Relationships>"
                ),
            ),
            (
                "ppt/slides/slide1.xml",
                format!("<p:sld {ns}><p:cSld><p:spTree>{slide}</p:spTree></p:cSld></p:sld>"),
            ),
        ];
        std::fs::write(&p, zipped(&parts)).unwrap();
        assert_eq!(
            read_pptx(&p).unwrap().text,
            "<em>Slide 1 / 1</em>\n\n## План\n\n- one\n    - <strong>deep</strong>\n\nbox"
        );
    }

    #[test]
    fn pieces() {
        assert_eq!(join_part("ppt/slides", "../media/a.png"), "ppt/media/a.png");
        assert_eq!(join_part("word", "/word/media/a.png"), "word/media/a.png");
        assert_eq!(escape_start("12. text"), "12\\. text");
        assert_eq!(escape_start("2024 рік"), "2024 рік");
        assert_eq!(link("x", "javascript:alert(1)"), "x");
        assert_eq!(link("x", "file:///etc/passwd"), "x");
    }
}
