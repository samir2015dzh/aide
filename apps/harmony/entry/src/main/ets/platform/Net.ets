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
  private onClose: () => void;

  constructor(ws: webSocket.WebSocket, onClose: () => void) {
    this.ws = ws;
    this.onClose = onClose;
  }

  async write(b: Uint8Array): Promise<void> {
    const ok = await this.ws.send(arrayBuffer(b));
    if (!ok) throw new Error('websocket closed');
  }

  close(): void {
    this.onClose();
    this.ws.close().catch(() => {});
  }
}

const WS_CONNECT_TIMEOUT = 15000;

export class HarmonyWs implements WsDialer {
  dial(url: string, protocol: string, h: WsHandlers): Promise<Sink> {
    return new Promise<Sink>((resolve: (s: Sink) => void, reject: (e: Error) => void) => {
      const ws = webSocket.createWebSocket();
      let open = false;
      let ended = false;
      const clearListeners = (): void => {
        try { ws.off('open'); } catch (e) {}
        try { ws.off('message'); } catch (e) {}
        try { ws.off('close'); } catch (e) {}
        try { ws.off('error'); } catch (e) {}
      };
      const end = (why: string): void => {
        if (ended) return;
        ended = true;
        clearTimeout(timer);
        clearListeners();
        if (open) h.closed(why);
        else {
          ws.close().catch(() => {});
          reject(new Error('websocket: ' + why));
        }
      };
      const timer = setTimeout(() => {
        end('connect timed out');
      }, WS_CONNECT_TIMEOUT);
      ws.on('open', () => {
        if (ended) {
          ws.close().catch(() => {});
          return;
        }
        open = true;
        clearTimeout(timer);
        resolve(new WsSink(ws, () => {
          ended = true;
          clearListeners();
        }));
      });
      ws.on('message', (err: BusinessError, data: string | ArrayBuffer) => {
        if (!ended && data instanceof ArrayBuffer) h.data(new Uint8Array(data));
      });
      ws.on('close', (err: BusinessError, r: webSocket.CloseResult) => {
        const detail = r !== undefined && r !== null ? (r.code + ' ' + r.reason)
          : (err !== undefined && err !== null && err.message !== undefined ? err.message : 'closed');
        end(detail);
      });
      ws.on('error', (err: BusinessError) => {
        end(err !== undefined && err !== null && err.message !== undefined ? err.message : 'error');
      });
      const opts: webSocket.WebSocketRequestOptions = { protocol: protocol };
      ws.connect(url, opts).catch((e: BusinessError) => {
        end(e !== undefined && e !== null && e.message !== undefined ? e.message : 'connect failed');
      });
    });
  }
}
