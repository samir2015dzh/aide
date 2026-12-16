import { useEffect, useState } from "react";
import type { ToolResult } from "@aide/proto/session";
import { local } from "../api";
import { clipAppend, clippedText, emptyClip, type Clipped } from "./outputClip";

/** Whole outputs read lately (each at most about 256 KB: its head and tail), so a row opened again shows at once. */
const read = new Map<string, Clipped>();
const readAtMost = 20;

/** Whether a result's event holds only part of its output: a preview, or its first 16 KiB. */
export function partialOutput(r: ToolResult): boolean {
  return r.preview || r.size > BigInt(new TextEncoder().encode(r.summary).length);
}

/**
 * A tool's output as its row shows it: what its event holds, and once the
 * row is open the whole output (ReadToolOutput, docs/state-sync.md §3.5),
 * shown as it arrives; past about 256 KB its head and tail, `cutNote` (how
 * many bytes were left out) between them (工单 #291 #30).
 */
export function useToolOutput(sessionId: string, r: ToolResult | undefined, seq: bigint | undefined, open: boolean, cutNote: (bytes: number) => string): { text: string; reading: boolean; failed: boolean } {
  const key = `${sessionId}/${r?.callId}`;
  const partial = r !== undefined && partialOutput(r);
  const [got, setGot] = useState<{ key: string; clip: Clipped; bytes: number; done: boolean; failed: boolean }>(() => ({ key, clip: read.get(key) ?? emptyClip, bytes: 0, done: read.has(key), failed: false }));
  const current = got.key === key ? got : { key, clip: read.get(key) ?? emptyClip, bytes: 0, done: read.has(key), failed: false };
  const want = open && partial && !current.done && !current.failed;
  useEffect(() => {
    if (!want || !r) return;
    const stop = new AbortController();
    (async () => {
      const decoder = new TextDecoder();
      // Kept as its head and tail, never one string of all of it (工单 #291 #30).
      let clip = emptyClip;
      let bytes = 0;
      try {
        for await (const c of local.readToolOutput({ sessionId, callId: r.callId, seq: seq ?? 0n }, { signal: stop.signal })) {
          bytes += c.data.length;
          clip = clipAppend(clip, decoder.decode(c.data, { stream: true }));
          setGot({ key, clip, bytes, done: false, failed: false });
        }
        clip = clipAppend(clip, decoder.decode());
        if (clip.cut > 0) clip = { ...clip, cut: cutBytes(clip, bytes) };
        read.set(key, clip);
        if (read.size > readAtMost) read.delete(read.keys().next().value!);
        setGot({ key, clip, bytes, done: true, failed: false });
      } catch {
        if (!stop.signal.aborted) setGot({ key, clip: emptyClip, bytes: 0, done: false, failed: true });
      }
    })();
    return () => stop.abort();
  }, [want, key]);
  if (!r) return { text: "", reading: false, failed: false };
  if (!partial) return { text: r.summary, reading: false, failed: false };
  const { clip } = current;
  // While it comes the cut is counted in characters; done, in bytes (cutBytes).
  const text = clippedText(clip, (n) => cutNote(current.done || current.bytes === 0 ? n : cutBytes(clip, current.bytes)));
  return { text: text !== "" ? text : r.summary, reading: want, failed: current.failed };
}

/** The bytes of the output left out between its head and tail: all it came to, but those shown. */
function cutBytes(c: Clipped, all: number): number {
  const enc = new TextEncoder();
  return Math.max(0, all - enc.encode(c.head).length - enc.encode(c.tail).length);
}
