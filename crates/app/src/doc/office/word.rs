//! Word documents.

use super::*;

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
