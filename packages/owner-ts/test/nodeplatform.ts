// HTTP and WebSocket for the tests: Node's fetch and WebSocket (the app has HarmonyOS's).
import type { Http, WsDialer, WsHandlers } from "../src/relay";
import { HttpReply } from "../src/relay";
import type { Sink } from "../src/stream";

export const nodeHttp: Http = {
  async post(url, contentType, body) {
    const r = await fetch(url, { method: "POST", headers: { "Content-Type": contentType, "Connect-Protocol-Version": "1" }, body });
    const out = new HttpReply();
    out.status = r.status;
    out.body = new Uint8Array(await r.arrayBuffer());
    return out;
  },
};

export const nodeWs: WsDialer = {
  dial(url: string, protocol: string, h: WsHandlers): Promise<Sink> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url, protocol);
      ws.binaryType = "arraybuffer";
      let open = false;
      ws.onopen = () => {
        open = true;
        resolve({
          async write(b: Uint8Array) {
            if (ws.readyState !== WebSocket.OPEN) throw new Error("websocket closed");
            ws.send(b);
          },
          close() {
            ws.close();
          },
        });
      };
      ws.onmessage = (e) => h.data(new Uint8Array(e.data as ArrayBuffer));
      ws.onclose = (e) => (open ? h.closed(`${e.code} ${e.reason}`) : reject(new Error(`websocket ${e.code}`)));
      ws.onerror = () => { if (!open) reject(new Error("websocket error")); };
    });
  },
};
