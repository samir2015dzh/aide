import { useEffect, useState, type FormEvent } from "react";
import { useCloseSheet, useSheetDirty } from "./close";
import { useTranslation } from "react-i18next";
import { local } from "../api";
import { errorText, useStore, type Sheet } from "../store";
import { ErrorLine, useAction } from "./common";

const STARTER_RULES = [
  "node_modules/",
  "dist/",
  "build/",
  ".next/",
  "coverage/",
  "vendor/",
  "target/",
  "*.log",
  ".env*",
];

/**
 * Project `.antigravityignore` viewer & editor (工单 #216): loads the project's
 * ignore rules from its machine, offers one-click starter patterns, and writes
 * the updated file back.
 */
export function ProjectIgnoreSheet({ sheet }: { sheet: Extract<Sheet, { kind: "projectIgnore" }> }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const [loading, setLoading] = useState(true);
  const [loadErr, setLoadErr] = useState("");
  const [filePath, setFilePath] = useState("");
  const [exists, setExists] = useState(false);
  const [content, setContent] = useState("");
  const [loaded, setLoaded] = useState("");
  const act = useAction();
  // Cancelled with the rules changed, it asks first (工单 #291 #3).
  useSheetDirty(!loading && content !== loaded);
  const close = useCloseSheet();

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setLoadErr("");
    local
      .getProjectIgnore({ machineId: sheet.machineId, projectId: sheet.projectId })
      .then(
        (res) => {
          if (!alive) return;
          setFilePath(res.path);
          setExists(res.exists);
          setContent(res.content);
          setLoaded(res.content);
          setLoading(false);
        },
        (e) => {
          if (!alive) return;
          setLoadErr(errorText(e));
          setLoading(false);
        },
      );
    return () => {
      alive = false;
    };
  }, [sheet.machineId, sheet.projectId]);

  const addRule = (rule: string) => {
    setContent((prev) => {
      const lines = prev.split(/\r?\n/).map((l) => l.trim());
      if (lines.includes(rule)) return prev;
      const trimmed = prev.replace(/\s+$/, "");
      return trimmed ? `${trimmed}\n${rule}\n` : `${rule}\n`;
    });
  };

  const insertStarterTemplate = () => {
    setContent((prev) => {
      const existing = new Set(prev.split(/\r?\n/).map((l) => l.trim()));
      const missing = STARTER_RULES.filter((r) => !existing.has(r));
      if (missing.length === 0) return prev;
      const trimmed = prev.replace(/\s+$/, "");
      return trimmed ? `${trimmed}\n${missing.join("\n")}\n` : `${missing.join("\n")}\n`;
    });
  };

  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (loading || act.busy) return;
    await act.go(async () => {
      await local.setProjectIgnore({
        machineId: sheet.machineId,
        projectId: sheet.projectId,
        content,
      });
      await st.refresh();
      st.show(t("projectIgnore.saved", { name: sheet.projectName }));
      st.set({ sheet: null });
    });
  };

  return (
    <form onSubmit={save}>
      <h3 id="sheet-title">{t("projectIgnore.title", { name: sheet.projectName })}</h3>
      <p className="sub">{t("projectIgnore.sub")}</p>
      {loading ? (
        <p className="sheet-note muted">{t("projectIgnore.loading")}</p>
      ) : (
        <>
          {filePath && (
            <p className="sheet-note muted">
              <span className="mono sel-text">{filePath}</span>
              {" · "}
              <span>{t(exists ? "projectIgnore.exists" : "projectIgnore.notCreated")}</span>
            </p>
          )}
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 6, marginBottom: 8 }}>
            <span className="muted" style={{ fontSize: 12 }}>{t("projectIgnore.starters")}</span>
            {STARTER_RULES.map((rule) => (
              <button
                key={rule}
                type="button"
                className="chip mono"
                style={{ cursor: "pointer", border: 0 }}
                onClick={() => addRule(rule)}
              >
                + {rule}
              </button>
            ))}
            <button type="button" className="btn sm" onClick={insertStarterTemplate}>
              {t("projectIgnore.insertStarter")}
            </button>
          </div>
          <textarea
            className="field mono ns-prompt"
            rows={10}
            autoFocus
            value={content}
            placeholder={t("projectIgnore.placeholder")}
            onChange={(e) => setContent(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && save(e)}
          />
        </>
      )}
      <ErrorLine text={loadErr || act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={close}>
          {t("cancel")}
        </button>
        <button type="submit" className="btn primary" disabled={loading || act.busy || Boolean(loadErr)}>
          {act.busy ? t("projectIgnore.saving") : t("projectIgnore.save")}
        </button>
      </div>
    </form>
  );
}
