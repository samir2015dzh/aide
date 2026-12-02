// A tunnel to a machine (PORT-SPEC §2.4, M10): through the relay a yamux stream (StreamHeader TUNNEL), on it TLS 1.3
// with this device's tunnel certificate, the machine's checked as transport.VerifyPeer checks it, then HTTP/2.

import { equal, ProtoReader, WIRE_BYTES } from "./bytes";
import type { DeviceKey, TlsCrypto } from "./crypto";
import { H2Client } from "./h2";
import { RootChain, Signed, Trust } from "./identity";
import type { Identity, RelayConnection } from "./relay";
import { deviceCredentials, STREAM_TUNNEL, streamHeader } from "./relaymsg";
import type { Sink, Source } from "./stream";
import { frame } from "./stream";
import { TlsConnection } from "./tls13";
import { tunnelCertificate, PeerCert } from "./x509";

/** aide.identity.v1.Credentials as a machine presents them: its cert and the chain that signs it. */
export class MachineCredentials {
  machineCert: Signed | null = null;
  rootChain: RootChain = new RootChain();

  static decode(b: Uint8Array): MachineCredentials {
    const c = new MachineCredentials();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 2 && r.wire === WIRE_BYTES) c.machineCert = Signed.decode(r.bytes());
      else if (r.field === 5 && r.wire === WIRE_BYTES) c.rootChain = RootChain.decode(r.bytes());
      else r.skip();
    }
    return c;
  }
}

/**
 * Checks the peer is the machine wanted (transport.VerifyPeer): its credentials, after a longer chain it carries is
 * taken, are a machine cert the owner's root signs, for machineId, and its certificate's key is that cert's key.
 */
export async function verifyMachine(trust: Trust, machineId: string, cert: PeerCert): Promise<RootChain | null> {
  if (cert.credentials.length === 0) throw new Error("peer certificate carries no aide credentials");
  const creds = MachineCredentials.decode(cert.credentials);
  if (creds.rootChain.certs.length > 0) await trust.acceptRootChain(creds.rootChain);
  if (creds.machineCert === null) throw new Error("the peer is not a machine");
  const m = await trust.verifyMachineCert(creds.machineCert);
  if (m.machineId !== machineId) throw new Error(`the peer is machine ${m.machineId}, not ${machineId}`);
  if (!equal(m.machinePublicKey, cert.spki)) throw new Error("certificate key does not match credentials");
  return creds.rootChain.certs.length > 0 ? creds.rootChain : null;
}

/** TLS (this device's certificate, the machine checked) and HTTP/2 over a byte stream to the machine. */
export async function openTunnelOver(c: TlsCrypto, key: DeviceKey, id: Identity, trust: Trust, machineId: string, input: Source, output: Sink): Promise<H2Client> {
  const serial = c.random(8);
  serial[0] &= 0x3f;
  if (serial[0] === 0) serial[0] = 1;
  const cert = await tunnelCertificate(key, deviceCredentials(id.rootChain, id.deviceCert), serial, Date.now());
  const tls = new TlsConnection(c, input, output);
  let pendingChain: RootChain | null = null;
  try {
    await tls.handshake(key, cert, async (p: PeerCert) => {
      pendingChain = await verifyMachine(trust.clone(), machineId, p);
    });
    if (tls.peer.alpn !== "h2") throw new Error("the machine did not agree to HTTP/2");
    if (pendingChain !== null) await trust.acceptRootChain(pendingChain);
    const h2 = new H2Client(tls, tls);
    await h2.start();
    return h2;
  } catch (e) {
    tls.close();
    throw e instanceof Error ? e : new Error("tunnel failed");
  }
}

/** A tunnel to a machine through the relay (a yamux stream, StreamHeader TUNNEL). */
export async function openTunnel(c: TlsCrypto, key: DeviceKey, id: Identity, trust: Trust, relay: RelayConnection, machineId: string): Promise<H2Client> {
  const s = await relay.session.open();
  try {
    await s.write(frame(streamHeader(STREAM_TUNNEL, machineId)));
    return await openTunnelOver(c, key, id, trust, machineId, s, s);
  } catch (e) {
    s.close();
    throw e instanceof Error ? e : new Error("tunnel failed");
  }
}
