/**
 * A diagram's colours, from the design tokens (styles/fluent-tokens.css), so a
 * chart's boxes and lines are the app's own greys and text in light and dark.
 * Mermaid works its shades out from plain colours, so each token is read as
 * the hex it holds; one that isn't (or no page to read) falls back to the
 * value the token file gives it (工单 #291 #62).
 */
export type Read = (token: string) => string;

const fallback = {
  light: {
    "--surface-solid-white": "#ffffff", "--color-text": "#1c1c21", "--color-text-muted": "#64646d",
    "--color-border-strong": "#c9c9d1", "--surface-table-head": "#f4f4f6", "--surface-code": "#f9f9fb",
  },
  dark: {
    "--surface-solid-white": "#2d2d33", "--color-text": "#ededf1", "--color-text-muted": "#9b9ba4",
    "--color-border-strong": "#4a4a52", "--surface-table-head": "#232327", "--surface-code": "#1f1f23",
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
    // Boxes: the page's own surface, edged in the strong hairline.
    primaryColor: pick(dark ? "--surface-table-head" : "--surface-code"), primaryTextColor: pick("--color-text"),
    primaryBorderColor: pick("--color-border-strong"), lineColor: pick("--color-text-muted"),
    secondaryColor: pick("--surface-table-head"), tertiaryColor: pick("--surface-code"),
    edgeLabelBackground: page,
  };
}

/** Reads a token off the page, where there is one. */
export const readToken: Read = (token) =>
  typeof document === "undefined" ? "" : getComputedStyle(document.documentElement).getPropertyValue(token);
