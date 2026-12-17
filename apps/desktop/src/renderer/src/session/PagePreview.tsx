import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { local } from "../api";
import { Icon } from "../icons";
import { Dialog } from "./markdown/Dialog";
import { previewDocument } from "./previewDoc";
import { useContentSession } from "./scope";

// A web page a reply handed over, shown rendered (工单 #295, after PocketAgents): read from the session's machine
// (ReadAttachment, as it is now) and drawn in a frame that may do nothing but show it: sandboxed with no permission at
// all (no scripts, no same origin, no forms, popups or navigating the window), and a policy of its own that loads
// nothing from anywhere (previewDocument). The tag itself still opens the changes or copies the path.

/** The preview's button beside a page's tag; none outside a session (nothing to read it from). */
export function PagePreviewButton({ path, name }: { path: string; name: string }) {
  const { t } = useTranslation("session");
  const sessionId = useContentSession();
  const [open, setOpen] = useState(false);
  if (sessionId === "") return null;
  return (
    <>
      <button type="button" className="am-dlv-pv" title={t("chat.pagePreview", { name })} aria-label={t("chat.pagePreview", { name })} onClick={() => setOpen(true)}>
        <Icon name="eye" className="sm" />
      </button>
      {open && <PagePreview sessionId={sessionId} path={path} name={name} onClose={() => setOpen(false)} />}
    </>
  );
}

function PagePreview({ sessionId, path, name, onClose }: { sessionId: string; path: string; name: string; onClose: () => void }) {
  const { t } = useTranslation("session");
  const [got, setGot] = useState<{ html: string } | "loading" | "failed">("loading");
  const [ask, setAsk] = useState(0);
  useEffect(() => {
    let live = true;
    setGot("loading");
    local
      .readAttachment({ sessionId, path })
      .then((res) => live && setGot({ html: new TextDecoder().decode(res.data) }))
      .catch(() => live && setGot("failed"));
    return () => void (live = false);
  }, [sessionId, path, ask]);
  return (
    <Dialog label={t("chat.pagePreviewTitle", { name })} width="min(1100px, calc(100vw - 48px))" className="pg-preview" onClose={onClose}>
      <header className="pg-head">
        <Icon name="web" className="sm" />
        <b className="mono" title={path}>{name}</b>
        <span className="dim">{t("chat.pagePreviewNote")}</span>
        <button type="button" className="btn sm" onClick={() => setAsk((n) => n + 1)}>{t("chat.pagePreviewReload")}</button>
        <button type="button" className="btn sm" onClick={onClose}>{t("chat.pagePreviewClose")}</button>
      </header>
      {got === "loading" && <p className="pg-state dim" role="status">{t("chat.pagePreviewLoading")}</p>}
      {got === "failed" && <p className="pg-state" role="status">{t("chat.pagePreviewFailed")}</p>}
      {typeof got === "object" && <iframe className="pg-frame" title={t("chat.pagePreviewTitle", { name })} sandbox="" referrerPolicy="no-referrer" srcDoc={previewDocument(got.html)} />}
    </Dialog>
  );
}
