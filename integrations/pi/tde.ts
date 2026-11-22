// tde-integration: pi status events for tde (decision 25).
//
// Installed by `tde setup pi` as ~/.pi/agent/extensions/tde.ts. It forwards pi's
// lifecycle events to `tde hook pi <event>`, with the session id and cwd as JSON on
// stdin. The hook inherits pi's environment, so the pane variables reach tde. Set
// TDE_BIN to use a tde that is not on PATH. A missing tde is ignored.
import { spawn } from "node:child_process";

const EVENTS = ["session_start", "agent_start", "agent_end", "session_shutdown"];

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
}
