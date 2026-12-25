//! Hover, go to definition and references.

use super::*;

/// How long the mouse must rest on a symbol before its hover opens. The
/// editor waits 150 ms itself and cancels the request on every mouse move.
const HOVER_REST: std::time::Duration = std::time::Duration::from_millis(850);

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lt::Hover>>> {
        let servers = self.servers(cx, |c| c.hover_provider.is_some());
        let pos = self.position(text, offset);
        let delay = (!HOVER_NOW.with(|f| f.replace(false))).then_some(HOVER_REST);
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            if let Some(d) = delay {
                executor.timer(d).await;
            }
            // first server with an answer (ty has types; ruff only lint docs)
            for s in servers.iter().rev() {
                let params = lt::HoverParams {
                    text_document_position_params: pos.clone(),
                    work_done_progress_params: Default::default(),
                };
                if let Ok(Some(h)) = s.request::<lt::request::HoverRequest>(params).await {
                    return Ok(Some(h));
                }
            }
            Ok(None)
        })
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lt::LocationLink>>> {
        let servers = self.servers(cx, |c| c.definition_provider.is_some());
        let pos = self.position(text, offset);
        let here = self.path.clone();
        cx.background_executor().spawn(async move {
            let here_uri = lsp::path_to_uri(&here);
            for s in servers.iter().rev() {
                let params = lt::GotoDefinitionParams {
                    text_document_position_params: pos.clone(),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                };
                let links = match s.request::<lt::request::GotoDefinition>(params).await {
                    Ok(Some(lt::GotoDefinitionResponse::Scalar(l))) => vec![link(l)],
                    Ok(Some(lt::GotoDefinitionResponse::Array(ls))) => {
                        ls.into_iter().map(link).collect()
                    }
                    Ok(Some(lt::GotoDefinitionResponse::Link(ls))) => ls,
                    _ => vec![],
                };
                if !links.is_empty() {
                    // Already on the definition: offer references instead.
                    let on_itself = links.iter().all(|l| {
                        l.target_uri == here_uri
                            && contains(&l.target_selection_range, pos.position)
                    });
                    if on_itself {
                        return Ok(refs_link(&here, pos.position).into_iter().collect());
                    }
                    return Ok(links);
                }
            }
            Ok(vec![])
        })
    }
}

const REFS_SCHEME: &str = "ferrum-refs://";

/// A pseudo-location meaning "show references of the symbol at pos".
pub(super) fn refs_link(path: &Path, pos: lt::Position) -> Option<lt::LocationLink> {
    let file = lsp::path_to_uri(path);
    let uri: lt::Uri = format!(
        "{REFS_SCHEME}{}#{}:{}",
        file.as_str().strip_prefix("file://")?,
        pos.line,
        pos.character
    )
    .parse()
    .ok()?;
    let r = lt::Range::new(pos, pos);
    Some(lt::LocationLink {
        origin_selection_range: None,
        target_uri: uri,
        target_range: r,
        target_selection_range: r,
    })
}

pub(super) fn parse_refs_uri(uri: &lt::Uri) -> Option<(PathBuf, lt::Position)> {
    let rest = uri.as_str().strip_prefix(REFS_SCHEME)?;
    let (path, frag) = rest.rsplit_once('#')?;
    let (l, c) = frag.split_once(':')?;
    let file: lt::Uri = format!("file://{path}").parse().ok()?;
    Some((
        lsp::uri_to_path(&file)?,
        lt::Position::new(l.parse().ok()?, c.parse().ok()?),
    ))
}

pub(super) fn contains(r: &lt::Range, p: lt::Position) -> bool {
    (r.start.line, r.start.character) <= (p.line, p.character)
        && (p.line, p.character) <= (r.end.line, r.end.character)
}

pub(super) fn link(l: lt::Location) -> lt::LocationLink {
    lt::LocationLink {
        origin_selection_range: None,
        target_uri: l.uri,
        target_range: l.range,
        target_selection_range: l.range,
    }
}
