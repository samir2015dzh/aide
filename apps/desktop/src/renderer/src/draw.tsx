import "./i18n";
import type { ComponentType } from "react";
import { I18nextProvider } from "react-i18next";
import { createRoot } from "react-dom/client";
import { i18n } from "../../shared/i18n";
import { releaseWhileHidden } from "./memory";
import { followMotion, stillWhileHidden } from "./motion";
import { platform } from "./platform";
import "./css";

document.documentElement.dataset.platform = platform;
// Whether anything moves (motion.ts).
followMotion();
// Where the system's scrollbars are not a Mac's overlay ones, the app draws Apple's thin ones (工单 #95, app.css).
if (window.aide?.platform !== "darwin") document.documentElement.classList.add("own-scrollbars");

// Titles go grey while another window has the focus (the .blurred rules).
window.aide?.onWindowFocus((focused) => document.documentElement.classList.toggle("blurred", !focused));
// Memory a long conversation held goes back while the window is hidden (memory.ts).
releaseWhileHidden();
// Nothing moves while the window is hidden (motion.ts).
stillWhileHidden();

/** Draws a window's page, with what every window has. */
export function draw(Page: ComponentType) {
  createRoot(document.getElementById("root")!).render(
    <I18nextProvider i18n={i18n}>
      <Page />
    </I18nextProvider>,
  );
}
