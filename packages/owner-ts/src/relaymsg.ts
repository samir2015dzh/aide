// The relay's messages the owner role sends and reads (aide.relay.v1, PORT-SPEC §1.4, §2.2, §2.3), by hand: the
// fields it uses, field numbers as relay.proto has them.

import { ProtoReader, ProtoWriter, WIRE_BYTES, WIRE_VARINT } from "./bytes";
import { RootChain, Signed } from "./identity";

export const ROLE_OWNER = 3;
export const STREAM_CONTROL = 1;
export const STREAM_TUNNEL = 2;
export const JOIN_DEVICE = 1;
export const PROTOCOL_VERSION = 1;

/** aide.relay.v1.Joiner: this device, as it asks to join the owner's account. */
export class Joiner {
  publicKey: Uint8Array = new Uint8Array(0);
  label: string = "";
  platform: string = "";
  hostname: string = "";

  encode(): Uint8Array {
    return new ProtoWriter().uint(1, JOIN_DEVICE).bytes(2, this.publicKey).string(3, this.label)
      .string(4, this.platform).string(5, this.hostname).finish();
  }
}

export function logInRequest(account: string, password: string, j: Joiner): Uint8Array {
  return new ProtoWriter().string(1, account).string(2, password).message(3, j.encode()).finish();
}

export function setUpRequest(setupCode: string, account: string, password: string, j: Joiner): Uint8Array {
  return new ProtoWriter().string(1, setupCode).string(2, account).string(3, password).message(4, j.encode()).finish();
}

/** aide.relay.v1.LogInResponse: the owner, their root chain, and this device's cert. */
export class LogInResponse {
  ownerId: string = "";
  rootChain: RootChain = new RootChain();
  credential: Signed = new Signed();
  account: string = "";

  static decode(b: Uint8Array): LogInResponse {
    const l = new LogInResponse();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) l.ownerId = r.string();
      else if (r.field === 2 && r.wire === WIRE_BYTES) l.rootChain = RootChain.decode(r.bytes());
      else if (r.field === 3 && r.wire === WIRE_BYTES) l.credential = Signed.decode(r.bytes());
      else if (r.field === 5 && r.wire === WIRE_BYTES) l.account = r.string();
      else r.skip();
    }
    return l;
  }
}

/** aide.relay.v1.Challenge: what the relay asks a connection to sign. */
export class Challenge {
  nonce: Uint8Array = new Uint8Array(0);
  relayId: string = "";

  static decode(b: Uint8Array): Challenge {
    const c = new Challenge();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) c.nonce = r.bytes();
      else if (r.field === 2 && r.wire === WIRE_BYTES) c.relayId = r.string();
      else r.skip();
    }
    return c;
  }
}

/** aide.identity.v1.Credentials with a device cert: who this device is, with the root chain that says so. */
export function deviceCredentials(chain: RootChain, deviceCert: Signed): Uint8Array {
  return new ProtoWriter().message(4, deviceCert.encode()).message(5, chain.encode()).finish();
}

export function hello(credentials: Uint8Array, proof: Uint8Array): Uint8Array {
  return new ProtoWriter().uint(1, ROLE_OWNER).message(2, credentials).bytes(3, proof).uint(4, PROTOCOL_VERSION).finish();
}

export class HelloResult {
  ok: boolean = false;
  error: string = "";

  static decode(b: Uint8Array): HelloResult {
    const h = new HelloResult();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_VARINT) h.ok = r.varint() !== 0;
      else if (r.field === 2 && r.wire === WIRE_BYTES) h.error = r.string();
      else r.skip();
    }
    return h;
  }
}

/** aide.relay.v1.StreamHeader: what a new stream is for (the control stream, or a tunnel to a machine). */
export function streamHeader(kind: number, machineId: string): Uint8Array {
  return new ProtoWriter().uint(1, kind).string(2, machineId).finish();
}
