import { describe, expect, test } from "vitest";
import { deliverableFile, replyDeliverables } from "./deliverables";

describe("a reply's deliverables (工单 #248)", () => {
  test("the files and pages it links to, each once, in order", () => {
    const reply = [
      "方案和原型都好了：[方案](docs/plan.md)、[原型](</tmp/out dir/demo.html>)，",
      "报告见 [report.pdf](file:///path/to/report.pdf)，PR 在 [#12](https://example.com/org/repo/pull/12)。",
      "再看一次 [方案](docs/plan.md)。",
    ].join("\n");
    expect(replyDeliverables(reply)).toEqual([
      { kind: "file", target: "docs/plan.md", label: "plan.md" },
      { kind: "file", target: "/tmp/out dir/demo.html", label: "demo.html" },
      { kind: "file", target: "/path/to/report.pdf", label: "report.pdf" },
      { kind: "link", target: "https://example.com/org/repo/pull/12", label: "#12" },
    ]);
  });

  test("only an explicit link: not pictures, code, cited lines, source or a repository's own notes", () => {
    const reply = [
      "![截图](shot.png) 改了 [main.ts](src/main.ts) 和 [这一行](src/a.go#L12)、[那里](a.go:3)，",
      "也更新了 [AGENTS.md](AGENTS.md)。跳到 [下面](#结论)，`[x](y.md)` 不算，邮件 [我](mailto:a@example.com) 不算。",
      "```md",
      "[在代码块里](inside.md)",
      "```",
      "裸地址 https://example.com 和路径 docs/plan.md 也不算。",
    ].join("\n");
    expect(replyDeliverables(reply)).toEqual([]);
  });

  test("a web link without words is named by its host", () => {
    expect(replyDeliverables("看 [](https://example.com/a)")).toEqual([{ kind: "link", target: "https://example.com/a", label: "example.com" }]);
  });

  test("what kind of file it is, by its name", () => {
    expect(deliverableFile("a/b/index.HTML")).toBe("page");
    expect(deliverableFile("build/app-release.apk")).toBe("package");
    expect(deliverableFile("README.md")).toBeUndefined();
    expect(deliverableFile("src/main.ts")).toBeUndefined();
    expect(deliverableFile("Makefile")).toBeUndefined();
  });
});
