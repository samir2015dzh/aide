/**
 * A diagram's colours, from the Fluent tokens (styles/fluent-tokens.css), so a
 * chart's boxes and lines are the app's own blue and text in light and dark.
 * Mermaid works its shades out from plain colours, so each token is read as
 * the hex it holds; one that isn't (or no page to read) falls back to the
 * value the token file gives it (工单 #291 #62).
 */
export type Read = (token: string) => string;

const fallback = {
  light: {
    "--surface-solid-white": "#ffffff", "--color-text": "#201f1e", "--color-text-muted": "#605e5c",
    "--color-fluent-blue": "#0078d4", "--color-accent-text": "#005a9e", "--surface-table-head": "#eeedec", "--surface-code": "#f6f5f4",
  },
  dark: {
    "--surface-solid-white": "#262a36", "--color-text": "#f3f2f1", "--color-text-muted": "#c8c6c4",
    "--color-fluent-blue": "#0078d4", "--color-accent-text": "#479ef5", "--surface-table-head": "#242834", "--surface-code": "#12151e",
  },
} as const;

type Token = keyof typeof fallback.light;

export function diagramColors(dark: boolean, read: Read = () => "") {
  const pick = (token: Token) => {
    const v = read(token).trim();
    return /^#[0-9a-f]{3}([0-9a-f]{3})?$/i.test(v) ? v : fallback[dark ? "dark" : "light"][token];
  };
  const page = pick("--surface-solid-white");
  return {
    darkMode: dark, background: page,
    // Boxes: the page's own surface, edged in the accent blue (its text shade in dark, which reads there).
    primaryColor: pick(dark ? "--surface-table-head" : "--surface-code"), primaryTextColor: pick("--color-text"),
    primaryBorderColor: pick(dark ? "--color-accent-text" : "--color-fluent-blue"), lineColor: pick("--color-text-muted"),
    secondaryColor: pick("--surface-table-head"), tertiaryColor: pick("--surface-code"),
    edgeLabelBackground: page,
  };
}

/** Reads a token off the page, where there is one. */
export const readToken: Read = (token) =>
  typeof document === "undefined" ? "" : getComputedStyle(document.documentElement).getPropertyValue(token);
