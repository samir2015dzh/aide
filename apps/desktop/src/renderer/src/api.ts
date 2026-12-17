import { createClient, type Transport } from "@connectrpc/connect";
import { createConnectTransport } from "@connectrpc/connect-web";
import { LocalService } from "@aide/proto/local";
import { unaryTimeout } from "./callTimeout";

// aided's LocalService, through the main process (app://aide/api).
const base = createConnectTransport({ baseUrl: "app://aide/api", useBinaryFormat: true });
// A single call is given up on after a while unless its work may rightly take long; streams never are (工单 #297 #37).
const transport: Transport = {
  unary: (method, signal, timeoutMs, header, input, contextValues) =>
    base.unary(method, signal, timeoutMs ?? unaryTimeout(method.name, input), header, input, contextValues),
  stream: (method, signal, timeoutMs, header, input, contextValues) => base.stream(method, signal, timeoutMs, header, input, contextValues),
};
export const local = createClient(LocalService, transport);
