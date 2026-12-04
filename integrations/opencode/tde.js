// tde-integration: opencode status events for tde (decision 25).
//
// Installed by `tde setup opencode` as ~/.config/opencode/plugins/tde.js. It forwards
// the bus events tde's state machine and the context sidebar's checks use to
// `tde hook opencode <type>`, the event as JSON on stdin. The hook runs in opencode's
// own environment, so $TMUX_PANE, $REX_BLOCK or $ZELLIJ_PANE_ID reach tde unchanged.
// `tde setup opencode` writes its own full path into the line below, so the hook finds
// tde whatever PATH opencode started with; set TDE_BIN to use another. A missing tde is
// ignored: status hooks must never break the agent.
import { spawn } from "node:child_process";

const EVENTS = new Set([
  "session.created",
  "session.status",
  "session.idle",
  "session.error",
  "permission.asked",
  "permission.updated",
  "permission.replied",
  "session.deleted",
  "todo.updated",
]);

const TDE = process.env.TDE_BIN || "tde";

// A heartbeat, so a long working turn is not taken for a stalled one: a message part
// changed (a tool ran, the model streamed). Only the session id is sent, never the
// part, and at most one every 10 s per session (one opencode process can run several).
const BEAT = "message.part.updated";
const lastBeat = new Map();

function send(type, payload) {
  try {
    const child = spawn(TDE, ["hook", "opencode", type], {
      stdio: ["pipe", "ignore", "ignore"],
    });
    child.on("error", () => {});
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(payload));
  } catch {
    // tde is not installed: nothing to report to.
  }
}

export const TdeStatus = async () => ({
  event: async ({ event }) => {
    if (!event) return;
    if (event.type === BEAT) {
      const props = event.properties || {};
      const sessionID = props.sessionID || (props.part && props.part.sessionID);
      const now = Date.now();
      if (now - (lastBeat.get(sessionID) || 0) < 10_000) return;
      lastBeat.set(sessionID, now);
      send(BEAT, { properties: { sessionID } });
      return;
    }
    if (event.type === "session.deleted") {
      const p = event.properties || {};
      lastBeat.delete(p.sessionID || (p.info && p.info.id));
    }
    if (EVENTS.has(event.type)) send(event.type, event);
  },
});
