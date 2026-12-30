import { useState } from "react";

/**
 * The id a message or a task goes out with: the same one while it is tried again, so that what did arrive, its answer
 * lost on the way, is not taken twice (the machine tells by it). Something else written is something new: under the old
 * id it would be taken for what had arrived, and lost.
 */
export class SendKey {
  private key = "";
  private written = "";

  of(...what: unknown[]): string {
    const now = JSON.stringify(what);
    if (!this.key || now !== this.written) {
      this.key = crypto.randomUUID();
      this.written = now;
    }
    return this.key;
  }

  /** It was taken: the same words next time are a new message. */
  taken() {
    this.key = "";
  }
}

export const useSendKey = (): SendKey => useState(() => new SendKey())[0];
