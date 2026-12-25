//! Semantic tokens, mapped onto one legend for all servers.

use super::*;

/// Token types the editor knows by name: LSP's standard ones and those
/// Python servers add. A server's own legend is mapped onto these by name.
const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
    "label",
    "selfParameter",
    "clsParameter",
    "builtinConstant",
    "member",
];

/// Modifiers that change a color in VS Code themes; the others are dropped.
const TOKEN_MODIFIERS: &[&str] = &["async", "defaultLibrary", "readonly", "static"];

/// Legend index of a type with a set of [`TOKEN_MODIFIERS`] (bit i = modifier i).
fn token_index(ty: usize, mods: u32) -> u32 {
    (ty as u32) << TOKEN_MODIFIERS.len() | mods
}

/// "variable.defaultLibrary.readonly" for every type x modifier set, in
/// [`token_index`] order (modifiers sorted, as the style resolver expects).
pub(super) fn legend() -> lt::SemanticTokensLegend {
    static NAMES: std::sync::OnceLock<Vec<lt::SemanticTokenType>> = std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let mut v = Vec::new();
        for ty in TOKEN_TYPES {
            for mask in 0..1u32 << TOKEN_MODIFIERS.len() {
                let mut name = ty.to_string();
                for (i, m) in TOKEN_MODIFIERS.iter().enumerate() {
                    if mask & 1 << i != 0 {
                        name.push('.');
                        name.push_str(m);
                    }
                }
                v.push(lt::SemanticTokenType::new(Box::leak(name.into_boxed_str())));
            }
        }
        v
    });
    lt::SemanticTokensLegend {
        token_types: names.clone(),
        token_modifiers: vec![],
    }
}

/// A server's raw tokens (`data`: 5 numbers per token) re-encoded against
/// [`legend`]; tokens of unknown types are dropped (tree-sitter colors stay).
pub(super) fn remap_tokens(data: &[u32], server: &lt::SemanticTokensLegend) -> lt::SemanticTokens {
    let types: Vec<Option<usize>> = server
        .token_types
        .iter()
        .map(|t| TOKEN_TYPES.iter().position(|n| *n == t.as_str()))
        .collect();
    let mods: Vec<Option<usize>> = server
        .token_modifiers
        .iter()
        .map(|m| TOKEN_MODIFIERS.iter().position(|n| *n == m.as_str()))
        .collect();
    let mut out = Vec::with_capacity(data.len() / 5);
    // deltas are relative to the previous token, so a dropped token's delta
    // carries over to the next kept one
    let (mut line, mut start) = (0u32, 0u32);
    let (mut last_line, mut last_start) = (0u32, 0u32);
    for t in data.as_chunks::<5>().0 {
        let (dl, ds, len, ty, bits) = (t[0], t[1], t[2], t[3], t[4]);
        if dl > 0 {
            line += dl;
            start = ds;
        } else {
            start += ds;
        }
        let Some(Some(ty)) = types.get(ty as usize) else {
            continue;
        };
        let mut mask = 0;
        for (i, m) in mods.iter().enumerate() {
            if bits & 1 << i != 0
                && let Some(j) = m
            {
                mask |= 1 << j;
            }
        }
        let delta_line = line - last_line;
        let delta_start = if delta_line == 0 {
            start - last_start
        } else {
            start
        };
        out.push(lt::SemanticToken {
            delta_line,
            delta_start,
            length: len,
            token_type: token_index(*ty, mask),
            token_modifiers_bitset: 0,
        });
        (last_line, last_start) = (line, start);
    }
    lt::SemanticTokens {
        result_id: None,
        data: out,
    }
}

impl DocumentRangeSemanticTokensProvider for Provider {
    fn legend(&self) -> lt::SemanticTokensLegend {
        legend()
    }

    fn semantic_tokens(
        &self,
        _: &Rope,
        _: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<lt::SemanticTokens>> {
        if !crate::vscode_theme::semantic_highlighting_enabled() {
            return Task::ready(Ok(lt::SemanticTokens::default()));
        }
        let server = self
            .servers(cx, |c| c.semantic_tokens_provider.is_some())
            .into_iter()
            .last();
        let Some(server) = server else {
            return Task::ready(Ok(lt::SemanticTokens::default()));
        };
        let server_legend = match &server.capabilities.semantic_tokens_provider {
            Some(lt::SemanticTokensServerCapabilities::SemanticTokensOptions(o)) => {
                o.legend.clone()
            }
            Some(lt::SemanticTokensServerCapabilities::SemanticTokensRegistrationOptions(o)) => {
                o.semantic_tokens_options.legend.clone()
            }
            None => return Task::ready(Ok(lt::SemanticTokens::default())),
        };
        let uri = lsp::path_to_uri(&self.path);
        cx.background_executor().spawn(async move {
            let res = server
                .request_value(
                    "textDocument/semanticTokens/full",
                    serde_json::json!({"textDocument": {"uri": uri.as_str()}}),
                )
                .await?;
            let data: Vec<u32> = res
                .get("data")
                .and_then(|d| serde_json::from_value(d.clone()).ok())
                .unwrap_or_default();
            Ok(remap_tokens(&data, &server_legend))
        })
    }
}
