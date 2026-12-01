// Runs HarmonyOS's ArkTS checker (the SDK's own TypeScript, ts.ArkTSLinter_1_1) over the library, as the app's
// build would: each .ts under src (and src/gen) is checked as an .ets file. The SDK is OpenHarmony's public one (ets component):
//   ARKTS_SDK=<…>/ets node tools/arkts-lint.cjs src
// Exits non-zero on any problem; prints a note and exits 0 when the SDK is not there (CI without it).
const fs = require("fs");
const os = require("os");
const path = require("path");
const sdk = process.env.ARKTS_SDK || "/root/ohos-sdk/linux/ets";
const tsPath = path.join(sdk, "build-tools/ets-loader/node_modules/typescript");
if (!fs.existsSync(tsPath)) {
  console.log(`ArkTS SDK not found at ${sdk}: set ARKTS_SDK; nothing checked.`);
  process.exit(0);
}
const ts = require(tsPath);
const dir = path.resolve(process.argv[2] || "src");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "arkts-"));
const files = [];
const copy = (from, to) => {
  fs.mkdirSync(to, { recursive: true });
  for (const e of fs.readdirSync(from, { withFileTypes: true })) {
    if (e.isDirectory()) copy(path.join(from, e.name), path.join(to, e.name));
    else if (e.name.endsWith(".ts")) {
      const out = path.join(to, e.name.replace(/\.ts$/, ".ets"));
      fs.copyFileSync(path.join(from, e.name), out);
      files.push(out);
    }
  }
};
copy(dir, tmp);
// The globals the ArkTS runtime gives (its SDK declares them; ES2021's lib does not).
const globals = path.join(tmp, "globals.d.ts");
fs.writeFileSync(globals, "declare function setTimeout(cb: () => void, ms: number): number;\ndeclare function clearTimeout(id: number): void;\n");
files.push(globals);
const options = { target: ts.ScriptTarget.ES2021, module: ts.ModuleKind.ES2020, strict: true, noEmit: true, lib: ["lib.es2021.d.ts"] };
const host = ts.createIncrementalCompilerHost(options);
const builder = ts.createEmitAndSemanticDiagnosticsBuilderProgram(files, options, host);
const problems = [...ts.ArkTSLinter_1_1.runArkTSLinter(builder, undefined, undefined, "ArkTS_1_1"),
  ...builder.getSemanticDiagnostics(), ...builder.getSyntacticDiagnostics()];
for (const d of problems) {
  const p = d.file ? d.file.getLineAndCharacterOfPosition(d.start) : { line: 0 };
  const name = d.file ? path.relative(tmp, d.file.fileName).replace(/\.ets$/, ".ts") : "";
  console.log(`${name}:${p.line + 1} ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`);
}
fs.rmSync(tmp, { recursive: true, force: true });
console.log(`ArkTS: ${files.length} file(s), ${problems.length} problem(s)`);
process.exit(problems.length ? 1 : 0);
