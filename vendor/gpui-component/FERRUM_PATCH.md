# ferrum patch of gpui-component 0.12.0

Only font sizes in the editor's popovers changed (search for `ferrum:`):

- `src/input/popovers/mod.rs` — code blocks in hovers use `theme.mono_font_size`;
  popover prose uses `popover_text_size()` (80% of the editor font, at least the UI font)
- `src/input/popovers/hover_popover.rs` — hover text uses `popover_text_size()`
- `src/input/popovers/completion_menu.rs` — completion items use the editor font size
- `src/input/popovers/completion_menu.rs` — VS Code's suggest widget: 430px
  wide, labels never cut (the detail truncates), the details pane in the UI
  font at `popover_text_size()`, no taller than the list and scrolling, so a
  long docstring no longer pushes the menu away from the caret
- `src/input/popovers/{diagnostic_popover,hover_popover}.rs`, `src/input/overlay.rs` —
  a problem and the hover of its symbol share one card (problem first), so
  the hover no longer covers the problem
- `src/input/popovers/code_action_menu.rs` — code actions use `popover_text_size()`

To update: copy the new gpui-component release here and re-apply these edits.

# ferrum patch of gpui-base 0.12.0 (`vendor/gpui-base`)

Vim's block caret on a line with no character under it (the empty last line,
the end of the document). Search for `ferrum:`:

- `src/input/editor/decorations.rs` — `RangeDecoration` keeps empty ranges
  (`KEEPS_EMPTY`); only ferrum creates range decorations
- `src/input/base/element.rs` — an empty `Fill` range at a line end paints a
  one-space cell (`layout_line_end_cell`), like a selected newline
- `src/input/base/element.rs` — the visible spans that range decorations are
  queried with reach one byte past the visible end, so an empty range at the
  end of the document is found (the query only finds ranges starting before
  a span's end)
- `src/input/base/state.rs` — `set_selected_range_revealing`: sets a
  selection and scrolls to a given offset (vim's cursor) rather than to the
  selection's anchor, so a visual selection that grows past the screen scrolls
- `src/input/base/state.rs` — `apply_external_edits`: applies a file's
  on-disk changes as minimal edits keeping cursors, selections and the
  scroll position (VS Code's reload of a changed file)
- `src/input/base/element.rs` — overview ruler marks (problems, git
  changes) are painted over the scrollbar thumb, not under it
- `src/input/editor/lsp/{mod,semantic_tokens}.rs`, `src/input/editor/mod.rs` —
  `Lsp::semantic_token_style` (colors semantic tokens VS Code's way) and
  `refresh_semantic_tokens` / `clear_semantic_tokens`
- `src/diff/state.rs` — `DiffState::update_files`: replaces the files after
  an edit keeping the top source line, horizontal scroll and opened folds
  (`set_files` jumps back to the top); `scroll_top` accessor

To update: copy the new gpui-base release here and re-apply these edits.
