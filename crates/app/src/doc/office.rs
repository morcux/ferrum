//! Word and PowerPoint files as Markdown: their content (headings, text,
//! lists, tables, links, images), not the page layout.

use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::sync::Arc;

use gpui::Image;
use roxmltree::{Document, Node};
use zip::ZipArchive;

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

// ---- Word ----

#[derive(Default)]
struct Styles {
    /// Heading level (1–6) by style id.
    heading: HashMap<String, usize>,
    /// Numbering (id, level) by style id.
    list: HashMap<String, (String, usize)>,
}

fn read_styles(xml: &str) -> Styles {
    let mut styles = Styles::default();
    let Ok(doc) = parse(xml) else {
        return styles;
    };
    let mut parents: HashMap<&str, &str> = HashMap::new();
    let mut ids = Vec::new();
    for s in doc.root_element().children().filter(|n| is(n, "style")) {
        let Some(id) = attr(s, "styleId") else {
            continue;
        };
        ids.push(id);
        if let Some(p) = child(s, "basedOn").and_then(|n| attr(n, "val")) {
            parents.insert(id, p);
        }
        let name = child(s, "name").and_then(|n| attr(n, "val")).unwrap_or("");
        let props = child(s, "pPr");
        let outline = props
            .and_then(|p| child(p, "outlineLvl"))
            .and_then(|n| attr(n, "val")?.parse::<usize>().ok());
        let name = name.to_lowercase();
        let level = match name.strip_prefix("heading ") {
            Some(n) => n.parse().ok(),
            None if name == "title" => Some(1),
            None => outline.map(|l| l + 1),
        };
        if let Some(l) = level.filter(|l| (1..=9).contains(l)) {
            styles.heading.insert(id.to_string(), l.min(6));
        }
        if let Some(list) = props.and_then(numbering_of) {
            styles.list.insert(id.to_string(), list);
        }
    }
    // a style takes from the one it's based on
    for id in ids {
        let mut at = id;
        for _ in 0..16 {
            let Some(p) = parents.get(at) else { break };
            at = p;
            if let Some(l) = styles.heading.get(at).copied() {
                styles.heading.entry(id.to_string()).or_insert(l);
            }
            if let Some(l) = styles.list.get(at).cloned() {
                styles.list.entry(id.to_string()).or_insert(l);
            }
        }
    }
    styles
}

fn numbering_of(props: Node) -> Option<(String, usize)> {
    let n = child(props, "numPr")?;
    let id = child(n, "numId").and_then(|n| attr(n, "val"))?;
    let level = child(n, "ilvl")
        .and_then(|n| attr(n, "val")?.parse().ok())
        .unwrap_or(0);
    Some((id.to_string(), level))
}

/// (list id, level) -> is it numbered (else bullets)
fn read_numbering(xml: &str) -> HashMap<(String, usize), bool> {
    let mut out = HashMap::new();
    let Ok(doc) = parse(xml) else { return out };
    let root = doc.root_element();
    let mut kinds: HashMap<&str, Vec<(usize, bool)>> = HashMap::new();
    for a in root.children().filter(|n| is(n, "abstractNum")) {
        let levels = a.children().filter(|n| is(n, "lvl")).filter_map(|l| {
            let format = child(l, "numFmt").and_then(|n| attr(n, "val"));
            let numbered = !matches!(format, Some("bullet" | "none") | None);
            Some((attr(l, "ilvl")?.parse().ok()?, numbered))
        });
        if let Some(id) = attr(a, "abstractNumId") {
            kinds.insert(id, levels.collect());
        }
    }
    for n in root.children().filter(|n| is(n, "num")) {
        let (Some(id), Some(kind)) = (
            attr(n, "numId"),
            child(n, "abstractNumId").and_then(|a| attr(a, "val")),
        ) else {
            continue;
        };
        for (level, numbered) in kinds.get(kind).into_iter().flatten() {
            out.insert((id.to_string(), *level), *numbered);
        }
    }
    out
}

struct Word {
    zip: Archive,
    rels: Rels,
    styles: Styles,
    numbering: HashMap<(String, usize), bool>,
    counters: HashMap<(String, usize), usize>,
    media: Media,
}

pub fn read_docx(path: &Path) -> Result<Rendered, String> {
    let mut zip = open(path)?;
    let part = "word/document.xml";
    let xml = read_xml(&mut zip, part).ok_or("The file has no text to show.")?;
    let doc = parse(&xml)?;
    let styles = read_xml(&mut zip, "word/styles.xml");
    let numbering = read_xml(&mut zip, "word/numbering.xml");
    let mut word = Word {
        rels: read_rels(&mut zip, part),
        zip,
        styles: styles.map(|x| read_styles(&x)).unwrap_or_default(),
        numbering: numbering.map(|x| read_numbering(&x)).unwrap_or_default(),
        counters: HashMap::new(),
        media: Media {
            images: HashMap::new(),
            bytes: 0,
        },
    };
    let mut out = Blocks::default();
    if let Some(body) = child(doc.root_element(), "body") {
        word.blocks(body, &mut out, 0);
    }
    Ok(Rendered {
        text: out.out,
        html: false,
        images: word.media.images,
    })
}

/// Nesting deeper than any real document has.
const MAX_DEPTH: usize = 40;

impl Word {
    fn blocks(&mut self, parent: Node, out: &mut Blocks, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "p" => self.paragraph(n, out, depth),
                "tbl" => self.table(n, out, depth),
                "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" | "smartTag" => {
                    self.blocks(n, out, depth + 1)
                }
                "AlternateContent" => {
                    if let Some(c) = child(n, "Choice").or_else(|| child(n, "Fallback")) {
                        self.blocks(c, out, depth + 1)
                    }
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, p: Node, out: &mut Blocks, depth: usize) {
        let props = child(p, "pPr");
        let style = props
            .and_then(|p| child(p, "pStyle"))
            .and_then(|n| attr(n, "val"));
        let heading = props
            .and_then(|p| child(p, "outlineLvl"))
            .and_then(|n| attr(n, "val")?.parse::<usize>().ok())
            .filter(|l| *l < 9)
            .map(|l| (l + 1).min(6))
            .or_else(|| self.styles.heading.get(style?).copied());

        let mut inline = Inline::default();
        let mut boxes = Vec::new();
        self.inline(p, &mut inline, &mut boxes, heading.is_some(), depth);
        let text = inline.finish();

        let list = props
            .and_then(numbering_of)
            .or_else(|| self.styles.list.get(style?).cloned())
            // numbering 0 takes the paragraph out of the list
            .filter(|(id, _)| id != "0");
        if let Some(level) = heading {
            let text = text.replace("<br>", " ");
            if !text.is_empty() {
                out.push(&format!("{} {text}", "#".repeat(level)));
            }
        } else if let Some((id, level)) = list {
            let marker = if self.numbering.get(&(id.clone(), level)) == Some(&true) {
                self.counters.retain(|(i, l), _| *i != id || *l <= level);
                let n = self.counters.entry((id, level)).or_default();
                *n += 1;
                format!("{n}.")
            } else {
                "-".to_string()
            };
            out.item(level, &marker, &text);
        } else {
            out.push(&escape_start(&text));
        }
        // text boxes come after the paragraph they are attached to
        for b in boxes {
            self.blocks(b, out, depth + 1);
        }
    }

    fn inline<'a, 'i>(
        &mut self,
        parent: Node<'a, 'i>,
        out: &mut Inline,
        boxes: &mut Vec<Node<'a, 'i>>,
        heading: bool,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in parent.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "r" => {
                    let props = child(n, "rPr");
                    if flag(props, "vanish") {
                        continue;
                    }
                    let marks = Marks {
                        // headings are bold anyway
                        bold: !heading && flag(props, "b"),
                        italic: flag(props, "i"),
                        strike: flag(props, "strike"),
                    };
                    self.run(n, marks, out, boxes, depth);
                }
                "hyperlink" => {
                    let mut inner = Inline::default();
                    self.inline(n, &mut inner, boxes, heading, depth + 1);
                    let text = inner.finish();
                    let url = rel_attr(n, "id").and_then(|id| self.rels.get(id));
                    out.raw(&match url {
                        Some((url, true)) => link(&text, url),
                        _ => text,
                    });
                }
                // deleted text (`del`, `moveFrom`) stays out
                "ins" | "moveTo" | "smartTag" | "sdt" | "sdtContent" | "fldSimple"
                | "customXml" => self.inline(n, out, boxes, heading, depth + 1),
                "oMath" | "oMathPara" => {
                    let text: String = n
                        .descendants()
                        .filter(|d| is(d, "t"))
                        .filter_map(|d| d.text())
                        .collect();
                    out.text(&text, Marks::default());
                }
                _ => {}
            }
        }
    }

    fn run<'a, 'i>(
        &mut self,
        run: Node<'a, 'i>,
        marks: Marks,
        out: &mut Inline,
        boxes: &mut Vec<Node<'a, 'i>>,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in run.children().filter(Node::is_element) {
            match n.tag_name().name() {
                "t" => out.text(n.text().unwrap_or(""), marks),
                "tab" => out.text(" ", marks),
                "noBreakHyphen" => out.text("\u{2011}", marks),
                "br" | "cr" => {
                    if !matches!(attr(n, "type"), Some("page" | "column")) {
                        out.raw("<br>");
                    }
                }
                "drawing" | "pict" | "object" => {
                    for d in n.descendants() {
                        let id = match d.tag_name().name() {
                            "blip" => rel_attr(d, "embed"),
                            "imagedata" => rel_attr(d, "id"),
                            "txbxContent" => {
                                // the outer box brings the ones inside it
                                let nested = d
                                    .ancestors()
                                    .skip(1)
                                    .take_while(|a| *a != n)
                                    .any(|a| is(&a, "txbxContent"));
                                if !nested {
                                    boxes.push(d);
                                }
                                continue;
                            }
                            _ => continue,
                        };
                        // pictures in a text box come with its text
                        let boxed = d
                            .ancestors()
                            .take_while(|a| *a != n)
                            .any(|a| is(&a, "txbxContent"));
                        if boxed {
                            continue;
                        }
                        if let Some(md) = self.media.markdown(&mut self.zip, &self.rels, id) {
                            out.raw(&md);
                        }
                    }
                }
                "AlternateContent" => {
                    if let Some(c) = child(n, "Choice").or_else(|| child(n, "Fallback")) {
                        self.run(c, marks, out, boxes, depth + 1);
                    }
                }
                _ => {}
            }
        }
    }

    fn table(&mut self, tbl: Node, out: &mut Blocks, depth: usize) {
        let mut rows = Vec::new();
        let trs: Vec<_> = table_parts(tbl, "tr");
        // one cell is a frame around text, not a table
        if let [tr] = trs.as_slice()
            && let [tc] = table_parts(*tr, "tc").as_slice()
        {
            return self.blocks(*tc, out, depth + 1);
        }
        for tr in trs {
            let mut row = Vec::new();
            for tc in table_parts(tr, "tc") {
                let props = child(tc, "tcPr");
                let merged = props
                    .and_then(|p| child(p, "vMerge"))
                    .is_some_and(|n| attr(n, "val") != Some("restart"));
                let mut lines = Vec::new();
                if !merged {
                    self.cell(tc, &mut lines, depth + 1);
                }
                row.push(lines.join("<br>"));
                let span = props
                    .and_then(|p| child(p, "gridSpan"))
                    .and_then(|n| attr(n, "val")?.parse::<usize>().ok())
                    .unwrap_or(1);
                (1..span.min(64)).for_each(|_| row.push(String::new()));
            }
            rows.push(row);
        }
        out.push(&table(rows));
    }

    /// A cell holds one line of Markdown: paragraphs and nested tables flatten.
    fn cell(&mut self, parent: Node, lines: &mut Vec<String>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for n in parent.children().filter(Node::is_element) {
            if is(&n, "p") {
                let mut inline = Inline::default();
                let mut boxes = Vec::new();
                self.inline(n, &mut inline, &mut boxes, false, depth);
                let mut text = inline.finish();
                if !text.is_empty() && child(n, "pPr").and_then(numbering_of).is_some() {
                    text = format!("• {text}");
                }
                if !text.is_empty() {
                    lines.push(text);
                }
            } else if !is(&n, "tcPr") && !is(&n, "del") {
                self.cell(n, lines, depth + 1);
            }
        }
    }
}

/// Rows of a table or cells of a row, also when wrapped in a content control.
fn table_parts<'a, 'i>(parent: Node<'a, 'i>, name: &str) -> Vec<Node<'a, 'i>> {
    let mut out = Vec::new();
    for n in parent.children() {
        if is(&n, name) {
            out.push(n);
        } else if is(&n, "sdt")
            && let Some(c) = child(n, "sdtContent")
        {
            out.extend(c.children().filter(|c| is(c, name)));
        }
    }
    out
}

/// doc, rtf, odt: macOS turns them into HTML (its docx has no tables).
/// Pictures get lost on the way.
pub fn read_legacy(path: &Path) -> Result<Rendered, String> {
    if !cfg!(target_os = "macos") {
        return Err("This format has no preview on this system.".into());
    }
    let done = std::process::Command::new("/usr/bin/textutil")
        .args(["-convert", "html", "-stdout", "--"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let html = String::from_utf8_lossy(&done.stdout);
    let Some(at) = html.find("<body>") else {
        return Err("The file can't be read.".into());
    };
    Ok(Rendered {
        // a lone tab is dropped, and list markers stick to their text
        text: html[at..].replace("\t</span>", "&nbsp;</span>"),
        html: true,
        images: HashMap::new(),
    })
}

// ---- PowerPoint ----

pub fn read_pptx(path: &Path) -> Result<Rendered, String> {
    let mut zip = open(path)?;
    let part = "ppt/presentation.xml";
    let xml = read_xml(&mut zip, part).ok_or("The file has no slides to show.")?;
    let doc = parse(&xml)?;
    let rels = read_rels(&mut zip, part);
    let slides: Vec<String> = child(doc.root_element(), "sldIdLst")
        .into_iter()
        .flat_map(|l| l.children())
        .filter_map(|n| Some(rels.get(rel_attr(n, "id")?)?.0.clone()))
        .collect();
    let mut media = Media {
        images: HashMap::new(),
        bytes: 0,
    };
    let mut out = Blocks::default();
    for (ix, slide) in slides.iter().enumerate() {
        if ix > 0 {
            out.push("---");
        }
        out.push(&format!("<em>Slide {} / {}</em>", ix + 1, slides.len()));
        let Some(xml) = read_xml(&mut zip, slide) else {
            continue;
        };
        let rels = read_rels(&mut zip, slide);
        let doc = parse(&xml)?;
        let tree = child(doc.root_element(), "cSld").and_then(|n| child(n, "spTree"));
        if let Some(tree) = tree {
            shapes(tree, &mut zip, &rels, &mut media, &mut out, 0);
        }
    }
    Ok(Rendered {
        text: out.out,
        html: false,
        images: media.images,
    })
}

fn shapes(
    parent: Node,
    zip: &mut Archive,
    rels: &Rels,
    media: &mut Media,
    out: &mut Blocks,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    for n in parent.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "sp" => {
                let ph = n
                    .children()
                    .find(|c| is(c, "nvSpPr"))
                    .and_then(|p| child(p, "nvPr"))
                    .and_then(|p| child(p, "ph"));
                let kind = ph.map(|p| attr(p, "type").unwrap_or("body"));
                if matches!(kind, Some("sldNum" | "dt" | "ftr" | "hdr")) {
                    continue;
                }
                let Some(body) = child(n, "txBody") else {
                    continue;
                };
                let title = matches!(kind, Some("title" | "ctrTitle"));
                if title {
                    let lines: Vec<_> = body
                        .children()
                        .filter(|c| is(c, "p"))
                        .map(|p| slide_text(p, rels, true).replace("<br>", " "))
                        .filter(|t| !t.is_empty())
                        .collect();
                    if !lines.is_empty() {
                        out.push(&format!("## {}", lines.join(" ")));
                    }
                    continue;
                }
                for p in body.children().filter(|c| is(c, "p")) {
                    let text = slide_text(p, rels, false);
                    let props = child(p, "pPr");
                    let has = |name| props.is_some_and(|p| child(p, name).is_some());
                    // the main text of a slide has bullets unless told otherwise
                    let bullets = has("buChar")
                        || has("buAutoNum")
                        || (kind == Some("body") && !has("buNone"));
                    let level = props
                        .and_then(|p| attr(p, "lvl")?.parse().ok())
                        .unwrap_or(0);
                    if bullets {
                        out.item(level, "-", &text);
                    } else {
                        out.push(&escape_start(&text));
                    }
                }
            }
            "pic" => {
                let blip = n.descendants().find(|d| is(d, "blip"));
                let id = blip.and_then(|b| rel_attr(b, "embed"));
                if let Some(md) = media.markdown(zip, rels, id) {
                    out.push(&md);
                }
            }
            "graphicFrame" => {
                let Some(tbl) = n.descendants().find(|d| is(d, "tbl")) else {
                    continue;
                };
                let rows = tbl.children().filter(|c| is(c, "tr")).map(|tr| {
                    let cells = tr.children().filter(|c| is(c, "tc")).map(|tc| {
                        let lines = tc
                            .descendants()
                            .filter(|d| is(d, "p"))
                            .map(|p| slide_text(p, rels, false))
                            .filter(|t| !t.is_empty());
                        lines.collect::<Vec<_>>().join("<br>")
                    });
                    cells.collect()
                });
                out.push(&table(rows.collect()));
            }
            "grpSp" => shapes(n, zip, rels, media, out, depth + 1),
            "AlternateContent" => {
                if let Some(c) = child(n, "Choice").or_else(|| child(n, "Fallback")) {
                    shapes(c, zip, rels, media, out, depth + 1)
                }
            }
            _ => {}
        }
    }
}

/// `a:p`: runs, fields and line breaks.
fn slide_text(p: Node, rels: &Rels, heading: bool) -> String {
    let mut out = Inline::default();
    for n in p.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "r" | "fld" => {
                let props = child(n, "rPr");
                let on = |name| {
                    props
                        .and_then(|p| attr(p, name))
                        .is_some_and(|v| !matches!(v, "0" | "false" | "noStrike"))
                };
                let marks = Marks {
                    bold: !heading && on("b"),
                    italic: on("i"),
                    strike: on("strike"),
                };
                let text = child(n, "t").and_then(|t| t.text()).unwrap_or("");
                let url = props
                    .and_then(|p| child(p, "hlinkClick"))
                    .and_then(|h| rels.get(rel_attr(h, "id")?));
                match url {
                    Some((url, true)) => {
                        let mut inner = Inline::default();
                        inner.text(text, marks);
                        let inner = inner.finish();
                        out.raw(&link(&inner, url));
                    }
                    _ => out.text(text, marks),
                }
            }
            "br" => out.raw("<br>"),
            _ => {}
        }
    }
    out.finish()
}

#[cfg(test)]
pub mod tests {
    use std::io::Write as _;

    use super::{escape_start, join_part, link, read_docx, read_legacy, read_pptx};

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
