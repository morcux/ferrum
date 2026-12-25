// Loaded into the Claude adapter (`node --import`) for what it can't do for
// its clients. New requests come in as its request for stopping a task, which
// takes any id:
// - "background:<tool call id>": the running command or subagent goes on in
//   the background (Ctrl+B in the terminal). Answers `backgrounded`.
// - "cancel": like `session/cancel`, but answers with the ids of the messages
//   sent into the turn that Claude has not read (`unread`); a cancel drops
//   them. `steer` tells the id of each (`messageId`).
import { realpathSync } from "node:fs";
import { pathToFileURL } from "node:url";

const BACKGROUND = "background:";

const unreadOf = (session) =>
  [session?.activeTurn, ...(session?.turnQueue ?? [])].flatMap((turn) =>
    turn && !turn.settled ? [...(turn.steeredEchoes ?? [])] : [],
  );

try {
  const entry = pathToFileURL(realpathSync(process.argv[1]));
  const { ClaudeAcpAgent } = await import(new URL("./v1/acp-agent.js", entry));
  const agent = ClaudeAcpAgent.prototype;
  const { stopAsyncTask, steer } = agent;

  agent.stopAsyncTask = async function (params) {
    const { sessionId, asyncTaskId: id } = params;
    const session = this.sessions[sessionId];
    if (id.startsWith(BACKGROUND)) {
      const call = id.slice(BACKGROUND.length);
      const backgrounded = (await session?.query.backgroundTasks(call)) === true;
      return { stopped: false, backgrounded };
    }
    if (id === "cancel") {
      const unread = [...new Set(unreadOf(session))];
      await this.cancel({ sessionId });
      return { stopped: false, unread };
    }
    return stopAsyncTask.call(this, params);
  };

  agent.steer = async function (params, options) {
    const before = new Set(this.sessions[params.sessionId]?.sentUserUuids);
    const result = await steer.call(this, params, options);
    if (result?.outcome !== "injected") return result;
    const sent = [...(this.sessions[params.sessionId]?.sentUserUuids ?? [])];
    return { ...result, messageId: sent.find((id) => !before.has(id)) };
  };
} catch (error) {
  // an adapter built differently: it works, only without these
  console.error("ferrum: the adapter was not extended:", error);
}
