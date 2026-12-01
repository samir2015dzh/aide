// HTTP and WebSocket for the owner role (core/relay.ts Http, WsDialer), from HarmonyOS's Network Kit. The relay's
// WebSocket is one stream of bytes (PORT-SPEC §2.1): its binary messages are handed on as they come.

import { http, webSocket } from '@kit.NetworkKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { Http, HttpReply, WsDialer, WsHandlers } from '../core/relay';
import { Sink } from '../core/stream';

function arrayBuffer(b: Uint8Array): ArrayBuffer {
  return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
}

export class HarmonyHttp implements Http {
  async post(url: string, contentType: string, body: Uint8Array): Promise<HttpReply> {
    const req = http.createHttp();
    try {
      const header: Record<string, string> = { 'Content-Type': contentType, 'Connect-Protocol-Version': '1' };
      const r = await req.request(url, {
        method: http.RequestMethod.POST,
        header: header,
        extraData: arrayBuffer(body),
        expectDataType: http.HttpDataType.ARRAY_BUFFER,
        connectTimeout: 15000,
        readTimeout: 60000,
      });
      const out = new HttpReply();
      out.status = r.responseCode;
      if (r.result instanceof ArrayBuffer) out.body = new Uint8Array(r.result);
      return out;
    } finally {
      req.destroy();
    }
  }
}

class WsSink implements Sink {
  private ws: webSocket.WebSocket;

  constructor(ws: webSocket.WebSocket) {
    this.ws = ws;
  }

  async write(b: Uint8Array): Promise<void> {
    const ok = await this.ws.send(arrayBuffer(b));
    if (!ok) throw new Error('websocket closed');
  }

  close(): void {
    this.ws.close().catch(() => {});
  }
}

export class HarmonyWs implements WsDialer {
  dial(url: string, protocol: string, h: WsHandlers): Promise<Sink> {
    return new Promise<Sink>((resolve: (s: Sink) => void, reject: (e: Error) => void) => {
      const ws = webSocket.createWebSocket();
      let open = false;
      let ended = false;
      const end = (why: string): void => {
        if (ended) return;
        ended = true;
        if (open) h.closed(why);
        else reject(new Error('websocket: ' + why));
      };
      ws.on('open', () => {
        open = true;
        resolve(new WsSink(ws));
      });
      ws.on('message', (err: BusinessError, data: string | ArrayBuffer) => {
        if (data instanceof ArrayBuffer) h.data(new Uint8Array(data));
      });
      ws.on('close', (err: BusinessError, r: webSocket.CloseResult) => {
        end(r.code + ' ' + r.reason);
      });
      ws.on('error', (err: BusinessError) => {
        end(err.message);
      });
      const opts: webSocket.WebSocketRequestOptions = { protocol: protocol };
      ws.connect(url, opts).catch((e: BusinessError) => {
        end(e.message);
      });
    });
  }
}
