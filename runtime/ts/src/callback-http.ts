// The `node:http` adapter for callbacks (ADR-0062 D8): mounts `rt.callbacks.handle` at
// `POST|PUT /nolos/callbacks/<binding>[/<token>]`, one path per binding (a `url_token` binding
// adds its token, ADR-0071). The host owns the server, TLS and routing; the runtime never opens a
// port itself.

import type { IncomingMessage, ServerResponse } from "node:http";

import type { CallbackHandler } from "./callbacks.js";

/** The prefix every callback path starts with. */
export const CALLBACK_PATH = "/nolos/callbacks/";

/** A body larger than this is refused (413) before it is read in full. */
const MAX_BODY = 1 << 20;

/**
 * A `node:http` request listener for `callbacks`. Anything but `POST` or `PUT` under
 * {@link CALLBACK_PATH} is 404. The answer is written as soon as the callback is recorded (D14);
 * acting on it goes on after, and a failure there is left to the scheduler's next pass.
 */
export function callbackListener(callbacks: CallbackHandler): (req: IncomingMessage, res: ServerResponse) => void {
  return (req, res) => {
    const end = (status: number) => {
      res.writeHead(status, { "content-type": "text/plain" });
      res.end();
    };
    const url = new URL(req.url ?? "/", "http://callback.invalid");
    if ((req.method !== "POST" && req.method !== "PUT") || !url.pathname.startsWith(CALLBACK_PATH)) {
      end(404);
      return;
    }
    let binding: string;
    try {
      // The first segment; a `url_token` binding's token follows it (ADR-0071 decision 3).
      binding = decodeURIComponent(url.pathname.slice(CALLBACK_PATH.length).split("/")[0] ?? "");
    } catch {
      end(404);
      return;
    }
    const chunks: Buffer[] = [];
    let size = 0;
    let refused = false;
    req.on("data", (c: Buffer) => {
      size += c.length;
      if (size > MAX_BODY && !refused) {
        refused = true;
        end(413);
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on("end", () => {
      if (refused) return;
      const body = Buffer.concat(chunks).toString("utf8");
      callbacks
        .handle(binding, { method: req.method ?? "POST", path: url.pathname, headers: req.headers, body })
        .then(
          (answer) => {
            end(answer.status);
            return answer.acted;
          },
          // Nothing was recorded: the rail delivers it again (at-least-once).
          () => end(500),
        )
        .catch(() => undefined);
    });
  };
}
