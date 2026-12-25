use std::rc::Rc;

use gpui::{
    App, AppContext as _, Context, Empty, Entity, Global, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled, WeakEntity,
    Window, div,
};

use gpui::prelude::FluentBuilder as _;

use crate::{
    ActiveTheme as _,
    highlighter::DiagnosticEntry,
    input::{
        EditorState,
        popovers::{Popover, render_markdown},
    },
};

#[derive(Clone)]
pub struct DiagnosticAction {
    pub label: SharedString,
    pub run: Rc<dyn Fn(&DiagnosticEntry, Entity<EditorState>, &mut Window, &mut App)>,
}

impl Global for DiagnosticAction {}

pub struct DiagnosticPopover {
    state: WeakEntity<EditorState>,
    pub(crate) diagnostic: Rc<DiagnosticEntry>,
    /// ferrum: the symbol's hover, shown under the problem in the same card
    /// (VS Code), instead of a second popover drawn over this one.
    hover: Option<Rc<lsp_types::Hover>>,
}

impl DiagnosticPopover {
    pub fn new(
        diagnostic: &DiagnosticEntry,
        state: Entity<EditorState>,
        cx: &mut App,
    ) -> Entity<Self> {
        let diagnostic = Rc::new(diagnostic.clone());

        cx.new(|_| Self {
            diagnostic,
            hover: None,
            state: state.downgrade(),
        })
    }
}

impl DiagnosticPopover {
    pub(crate) fn set_hover(&mut self, hover: Option<Rc<lsp_types::Hover>>, cx: &mut Context<Self>) {
        let same = match (&self.hover, &hover) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.hover = hover;
            cx.notify();
        }
    }
}

impl Render for DiagnosticPopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(state) = self.state.upgrade() else {
            return Empty.into_any_element();
        };
        let message = self.diagnostic.message.clone();
        let hover = self.hover.as_deref().map(super::hover_popover::hover_markdown).filter(|h| !h.trim().is_empty());

        let (border, bg, fg) = (
            crate::highlighter::diagnostic_border(self.diagnostic.severity, cx),
            crate::highlighter::diagnostic_background(self.diagnostic.severity, cx),
            crate::highlighter::diagnostic_foreground(self.diagnostic.severity, cx),
        );

        Popover::new(
            "diagnostic-popover",
            state.clone(),
            self.diagnostic.range.clone(),
            {
                let action = cx.try_global::<DiagnosticAction>().cloned();
                let diagnostic = self.diagnostic.clone();
                let target = state.clone();
                move |window, cx| {
                    let body = render_markdown("message", message.clone(), window, cx);
                    let (diagnostic, target) = (diagnostic.clone(), target.clone());
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(body)
                        .when_some(action.clone(), |d, action| {
                            d.child(
                                div()
                                    .id("diagnostic-action")
                                    .pb_0p5()
                                    .cursor_pointer()
                                    .underline()
                                    .child(action.label.clone())
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        (action.run)(&diagnostic, target.clone(), window, cx);
                                    }),
                            )
                        })
                        // ferrum: the hover below the problem, in the hover's colors
                        .when_some(hover.clone(), |d, hover| {
                            d.child(
                                div()
                                    .mt_1()
                                    .pt_1()
                                    .border_t_1()
                                    .border_color(border)
                                    .text_color(cx.theme().popover_foreground)
                                    .child(render_markdown("hover", hover, window, cx)),
                            )
                        })
                        .into_any_element()
                }
            },
        )
        .px_1()
        .py_0p5()
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .into_any_element()
    }
}
