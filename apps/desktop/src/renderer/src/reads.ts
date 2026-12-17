// The same thing read again and again (a page reading every few seconds, 工单 #297 #34): on a slow link the reads
// overlap and may come back out of order. Only the newest one asked lands, and a tick while one is out asks none.
// No imports, so `node --test` loads this file.

export type NewestRead = {
  /** Whether a read is still out (a timer's tick then asks none). */
  busy: () => boolean;
  /** A read begins; the call it gives, made once it comes back, says whether it may land (no newer one landed first). */
  begin: () => () => boolean;
};

export function newestRead(): NewestRead {
  let asked = 0;
  let landed = 0;
  let out = 0;
  return {
    busy: () => out > 0,
    begin() {
      const n = ++asked;
      out++;
      let back = false;
      return () => {
        if (!back) {
          back = true;
          out--;
        }
        if (n < landed) return false;
        landed = n;
        return true;
      };
    },
  };
}
