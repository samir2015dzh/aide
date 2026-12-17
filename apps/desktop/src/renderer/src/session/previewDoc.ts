// What a deliverable's preview frame is given (工单 #295): the page as the machine read it, with a policy of its own
// first in its head, so it loads nothing from anywhere (no address on the network, nothing of the app's): only its
// own styles and what it carries inline as data. The frame's sandbox runs none of its scripts; the window's own policy
// (which a srcdoc frame inherits) holds besides. Plain functions: node --test loads this file.

export const previewPolicy = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; form-action 'none'; base-uri 'none'";

/** The page with the policy put first in its head: after its doctype when it has one, so it renders as it would. */
export function previewDocument(html: string): string {
  const meta = `<meta http-equiv="Content-Security-Policy" content="${previewPolicy}">`;
  const doctype = /^\s*<!doctype[^>]*>/i.exec(html);
  return doctype ? doctype[0] + meta + html.slice(doctype[0].length) : meta + html;
}
