//! PowerPoint presentations.

use super::*;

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
