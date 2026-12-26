//! What Claude has running besides the reply itself: subagents, background
//! commands, workflows. Fed by the agent's task events, so an agent counts as
//! running until it really ends, whatever its tool call says, whichever turn
//! started it and whatever the user has written since.

use std::time::{Duration, Instant};

use agent::{TaskEnd, TaskEvent};

/// Without a sign of life for this long, the row says so.
const QUIET: Duration = Duration::from_secs(60);

pub struct Task {
    pub id: String,
    pub tool_call: Option<String>,
    pub name: String,
    pub agent_type: Option<String>,
    kind: String,
    background: bool,
    ambient: bool,
    started: Instant,
    /// Last event about it.
    seen: Instant,
    pub ended: Option<(Instant, TaskEnd)>,
    pub tools: u64,
    /// What it does: its own summary, else its latest tool.
    pub doing: Option<String>,
}

impl Task {
    pub fn is_agent(&self) -> bool {
        self.kind == "local_agent"
    }

    pub fn running(&self) -> bool {
        self.ended.is_none()
    }

    /// Commands Claude waits for are ordinary tool calls in the chat.
    fn listed(&self) -> bool {
        !self.ambient && (self.is_agent() || self.background)
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .map_or(now, |(at, _)| at)
            .saturating_duration_since(self.started)
    }

    /// How long a running agent has been silent, when that is long.
    pub fn quiet(&self, now: Instant) -> Option<Duration> {
        let silent = now.saturating_duration_since(self.seen);
        (self.running() && self.is_agent() && silent >= QUIET).then_some(silent)
    }
}

#[derive(Default)]
pub struct Tasks {
    list: Vec<Task>,
    /// Claude itself works, since when (see [`TaskEvent::Session`]).
    session: Option<Instant>,
}

impl Tasks {
    pub fn apply(&mut self, ev: TaskEvent, now: Instant) {
        match ev {
            TaskEvent::Started {
                id,
                tool_call,
                description,
                agent_type,
                kind,
                background,
                ambient,
            } => {
                // a resumed agent starts again under its old id
                let old = self
                    .list
                    .iter()
                    .position(|t| t.id == id)
                    .map(|i| self.list.remove(i));
                self.list.push(Task {
                    id,
                    tool_call: tool_call.or(old.as_ref().and_then(|t| t.tool_call.clone())),
                    name: description,
                    agent_type,
                    kind,
                    background,
                    ambient,
                    started: now,
                    seen: now,
                    ended: None,
                    tools: old.map_or(0, |t| t.tools),
                    doing: None,
                });
            }
            TaskEvent::Progress {
                id,
                tools,
                last_tool,
                summary,
            } => {
                if let Some(t) = self.get(&id) {
                    t.seen = now;
                    t.tools = t.tools.max(tools);
                    if let Some(d) = summary.or(last_tool) {
                        t.doing = Some(d);
                    }
                }
            }
            TaskEvent::Background { id, background } => {
                if let Some(t) = self.get(&id) {
                    t.background = background;
                }
            }
            TaskEvent::Resumed { id } => {
                if let Some(t) = self.get(&id).filter(|t| !t.running()) {
                    (t.started, t.seen, t.ended) = (now, now, None);
                }
            }
            TaskEvent::Ended { id, end } => {
                if let Some(t) = self.get(&id) {
                    // the end is reported twice: keep the time of the first
                    t.ended = Some((t.ended.map_or(now, |(at, _)| at), end));
                }
                self.list.retain(|t| t.running() || t.listed());
            }
            TaskEvent::Session { running } => {
                self.session = running.then(|| self.session.unwrap_or(now));
            }
        }
    }

    fn get(&mut self, id: &str) -> Option<&mut Task> {
        self.list.iter_mut().find(|t| t.id == id)
    }

    /// A tool call of the agent started by `tool_call` moved: it is alive.
    pub fn touch(&mut self, tool_call: &str, now: Instant) {
        if let Some(t) = self
            .list
            .iter_mut()
            .find(|t| t.tool_call.as_deref() == Some(tool_call))
        {
            t.seen = now;
        }
    }

    /// Running ones first, and agents before background tasks.
    pub fn listed(&self) -> impl Iterator<Item = &Task> {
        let mut list: Vec<_> = self.list.iter().filter(|t| t.listed()).collect();
        list.sort_by_key(|t| (!t.running(), !t.is_agent()));
        list.into_iter()
    }

    pub fn any_running(&self) -> bool {
        self.listed().any(Task::running)
    }

    pub fn agents_running(&self) -> bool {
        self.agents_working() > 0
    }

    pub fn agents_working(&self) -> usize {
        self.listed()
            .filter(|t| t.running() && t.is_agent())
            .count()
    }

    /// Whether the agent started by this tool call still runs.
    pub fn runs(&self, tool_call: &str) -> bool {
        self.list
            .iter()
            .any(|t| t.running() && t.tool_call.as_deref() == Some(tool_call))
    }

    /// The tool call that started the task.
    pub fn tool_call(&self, id: &str) -> Option<&str> {
        self.list.iter().find(|t| t.id == id)?.tool_call.as_deref()
    }

    /// Whether Claude waits for this tool call's command or agent, so that it
    /// can go on in the background instead.
    pub fn can_background(&self, tool_call: &str) -> bool {
        self.list.iter().any(|t| {
            t.running()
                && !t.background
                && matches!(t.kind.as_str(), "local_bash" | "local_agent")
                && t.tool_call.as_deref() == Some(tool_call)
        })
    }

    pub fn session_since(&self) -> Option<Instant> {
        self.session
    }

    /// The user goes on: finished ones leave the list, running ones stay.
    pub fn forget_ended(&mut self) {
        self.list.retain(Task::running);
    }

    /// Another conversation, or the agent process is gone.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// "2 agents working · 1 command running · 3 done · 1 failed"
    pub fn summary(&self) -> String {
        let count = |f: &dyn Fn(&Task) -> bool| self.listed().filter(|t| f(t)).count();
        let named = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let ended = |e: TaskEnd| count(&|t| t.ended.is_some_and(|(_, x)| x == e));
        let agents = count(&|t| t.running() && t.is_agent());
        let others = count(&|t| t.running() && !t.is_agent());
        let mut out = Vec::new();
        if agents > 0 {
            out.push(format!("{} working", named(agents, "agent")));
        }
        if others > 0 {
            out.push(format!("{} running", named(others, "background task")));
        }
        for (n, what) in [
            (ended(TaskEnd::Completed), "done"),
            (ended(TaskEnd::Failed), "failed"),
            (ended(TaskEnd::Stopped), "stopped"),
        ] {
            if n > 0 {
                // "3 agents done" when nothing before it says what they are
                out.push(if out.is_empty() {
                    let all_agents = self.listed().all(Task::is_agent);
                    format!(
                        "{} {what}",
                        named(
                            n,
                            if all_agents {
                                "agent"
                            } else {
                                "background task"
                            }
                        )
                    )
                } else {
                    format!("{n} {what}")
                });
            }
        }
        out.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, TaskEnd, TaskEvent, Tasks};

    #[test]
    fn agents_come_before_background_tasks() {
        let mut t = Tasks::default();
        let now = Instant::now();
        t.apply(start("cmd", "local_bash", true), now);
        t.apply(start("agent", "local_agent", true), now);
        let ids: Vec<_> = t.listed().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["agent", "cmd"]);
    }

    #[test]
    fn running_ones_come_before_ended_ones() {
        let (mut t, now) = (Tasks::default(), Instant::now());
        t.apply(start("cmd", "local_bash", true), now);
        t.apply(start("a", "local_agent", true), now);
        t.apply(start("b", "local_agent", true), now);
        t.apply(end("a", TaskEnd::Completed), now);
        let ids: Vec<_> = t.listed().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["b", "cmd", "a"]);
    }

    fn start(id: &str, kind: &str, background: bool) -> TaskEvent {
        TaskEvent::Started {
            id: id.into(),
            tool_call: Some(format!("call-{id}")),
            description: id.into(),
            agent_type: None,
            kind: kind.into(),
            background,
            ambient: false,
        }
    }

    fn end(id: &str, end: TaskEnd) -> TaskEvent {
        TaskEvent::Ended { id: id.into(), end }
    }

    #[test]
    fn agents_run_until_they_end() {
        let (mut t, now) = (Tasks::default(), Instant::now());
        t.apply(start("a", "local_agent", true), now);
        t.apply(start("b", "local_agent", true), now);
        assert_eq!(t.summary(), "2 agents working");
        assert!(t.runs("call-a"));
        t.apply(end("a", TaskEnd::Completed), now + Duration::from_secs(5));
        // reported again later: the time stays
        t.apply(end("a", TaskEnd::Completed), now + Duration::from_secs(9));
        assert_eq!(t.summary(), "1 agent working · 1 done");
        assert_eq!(
            t.listed()
                .last()
                .unwrap()
                .elapsed(now + Duration::from_secs(60))
                .as_secs(),
            5
        );
        assert!(!t.runs("call-a"));
        // a new message from the user drops only the finished ones
        t.forget_ended();
        assert_eq!(t.summary(), "1 agent working");
        t.apply(end("b", TaskEnd::Failed), now);
        assert_eq!(t.summary(), "1 agent failed");
        assert!(!t.any_running());
        // given more work, it runs again
        t.apply(TaskEvent::Resumed { id: "b".into() }, now);
        assert!(t.agents_running());
    }

    #[test]
    fn only_background_commands_are_listed() {
        let (mut t, now) = (Tasks::default(), Instant::now());
        t.apply(start("fg", "local_bash", false), now);
        assert!(!t.any_running() && t.can_background("call-fg"));
        t.apply(
            TaskEvent::Background {
                id: "fg".into(),
                background: true,
            },
            now,
        );
        assert_eq!(t.summary(), "1 background task running");
        assert!(!t.agents_running() && !t.can_background("call-fg"));
        t.apply(start("x", "local_bash", false), now);
        t.apply(end("x", TaskEnd::Completed), now);
        assert!(!t.can_background("call-x"));
        assert_eq!(t.summary(), "1 background task running");
    }

    #[test]
    fn silence_shows_until_the_next_sign_of_life() {
        let (mut t, now) = (Tasks::default(), Instant::now());
        let later = now + Duration::from_secs(90);
        t.apply(start("a", "local_agent", true), now);
        assert!(
            t.listed()
                .next()
                .unwrap()
                .quiet(now + Duration::from_secs(30))
                .is_none()
        );
        assert_eq!(
            t.listed().next().unwrap().quiet(later).unwrap().as_secs(),
            90
        );
        t.touch("call-a", later);
        assert!(t.listed().next().unwrap().quiet(later).is_none());
    }
}
