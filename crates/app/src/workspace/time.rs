//! Counting the time spent on this window's project, and showing it.

use super::*;

impl Workspace {
    pub(super) fn flush_time_regularly(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(time_stats::FLUSH_EVERY)
                    .await;
                if this.update(cx, |this, cx| this.refresh_time(cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn refresh_time(&mut self, cx: &mut Context<Self>) {
        self.tracker.borrow_mut().flush();
        let log = time_stats::Log::load();
        let today = log.on(time_stats::today(), &self.root);
        if today != self.time_today {
            self.time_today = today;
            cx.notify();
        }
        if let Some(view) = &self.time {
            view.update(cx, |v, cx| v.set_log(log, cx));
        }
    }

    pub(super) fn show_time(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.peek = None;
        if self.time.is_none() {
            let root = self.root.clone();
            self.time = Some(cx.new(|cx| TimeView::new(root, Default::default(), cx)));
        }
        self.refresh_time(cx);
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn hide_time(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.time = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    /// Sees the mouse in the whole window before any element can stop the event.
    pub(super) fn watch_mouse(&self) -> impl IntoElement {
        fn on<E: MouseEvent>(tracker: &time_stats::SharedTracker, window: &mut Window) {
            let tracker = tracker.clone();
            window.on_mouse_event(move |_: &E, phase, window, _| {
                if phase == DispatchPhase::Capture && window.is_window_active() {
                    tracker.borrow_mut().input();
                }
            });
        }
        let tracker = self.tracker.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                on::<MouseMoveEvent>(&tracker, window);
                on::<MouseDownEvent>(&tracker, window);
                on::<ScrollEvent>(&tracker, window);
            },
        )
        .absolute()
        .size_0()
    }
}
