// tde-integration: pi status events for tde (decision 25).
//
// Installed by `tde setup pi` as ~/.pi/agent/extensions/tde.ts. It forwards pi's
// lifecycle events to `tde hook pi <event>`, with the session id and cwd as JSON on
// stdin. The hook inherits pi's environment, so the pane variables reach tde. Set
// TDE_BIN to use another tde: `tde setup pi` writes its own full path into the line
// below, so the hook finds tde whatever PATH pi started with. A missing tde is ignored.
import { spawn } from "node:child_process";

const EVENTS = ["session_start", "agent_start", "agent_end", "session_shutdown"];

// Heartbeats, so a long working turn is not taken for a stalled one: a tool call or
// its result. The payload is only the session id and cwd, and at most one every 10 s
// per session.
const BEATS = ["tool_call", "tool_result"];
const lastBeat = new Map<string, number>();

const TDE = process.env.TDE_BIN || "tde";

function send(name: string, payload: unknown): void {
  try {
    const child = spawn(TDE, ["hook", "pi", name], {
      stdio: ["pipe", "ignore", "ignore"],
    });
    child.on("error", () => {});
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(payload));
  } catch {
    // tde is not installed: nothing to report to.
  }
}

// Typed loosely on purpose: the extension must load with no pi type package around.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export default function tde(pi: any): void {
  for (const name of EVENTS) {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    pi.on(name, async (_event: unknown, ctx: any) => {
      send(name, {
        session_id: ctx?.sessionManager?.getSessionId?.(),
        cwd: ctx?.cwd,
      });
    });
  }
  for (const name of BEATS) {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    pi.on(name, async (_event: unknown, ctx: any) => {
      const session: string = ctx?.sessionManager?.getSessionId?.() ?? "";
      const now = Date.now();
      if (now - (lastBeat.get(session) ?? 0) < 10_000) return;
      lastBeat.set(session, now);
      send(name, { session_id: session || undefined, cwd: ctx?.cwd });
    });
  }
}
