// A doorbell's request and state, without React or aided (工单 #228, #229): node --test loads it.

type Problem = { field: string; code: string; message: string };
type Bell = { state: string };

/**
 * What is wrong with a webhook URL as typed, before anything is sent (工单 #228: said as the field is filled, never
 * at the last step). The relay checks again, addresses too.
 */
export function urlProblem(raw: string): Problem | undefined {
  const s = raw.trim();
  if (!s) return undefined;
  let u: URL;
  try {
    u = new URL(s);
  } catch {
    return { field: "url", code: "invalid", message: "" };
  }
  if (u.username || u.password) return { field: "url", code: "credentials_in_url", message: "" };
  // http on this computer is the relay's to judge (a test relay rings it; a real one refuses it, and says so).
  if (u.protocol !== "https:" && !(u.protocol === "http:" && ["127.0.0.1", "localhost", "[::1]"].includes(u.hostname))) {
    return { field: "url", code: "not_https", message: "" };
  }
  return undefined;
}

/** A doorbell that doesn't get through: broken (it stopped ringing) or failing (it still rings). */
export const unwell = (w: Bell) => w.state === "broken" || w.state === "failing";
