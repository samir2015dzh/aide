// Checks the app as its build would, without the build tools (they need a Huawei login): the owner role copied in
// (scripts/sync-core.sh), then every .ets and .ts under entry/src/main/ets type-checked by the SDK's own TypeScript
// with the ArkUI declarations and the API kits, and its .ets files by the ArkTS checker (ts.ArkTSLinter_1_1).
//   ARKTS_SDK=<…>/ets node tools/check.cjs
// The SDK is OpenHarmony's public one (ets component), as for packages/owner-ts. Exits non-zero on any problem.
const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");
const sdk = process.env.ARKTS_SDK || "/root/ohos-sdk/linux/ets";
const loader = path.join(sdk, "build-tools/ets-loader");
if (!fs.existsSync(loader)) {
  console.log(`ArkTS SDK not found at ${sdk}: set ARKTS_SDK; nothing checked.`);
  process.exit(0);
}
const ts = require(path.join(loader, "node_modules/typescript"));
const app = path.resolve(__dirname, "..");
execFileSync(path.join(app, "scripts/sync-core.sh"), { stdio: "inherit" });
const root = path.join(app, "entry/src/main/ets");
const files = [];
const walk = (d) => {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = path.join(d, e.name);
    if (e.isDirectory()) walk(p);
    else if (/\.(ets|ts)$/.test(e.name)) files.push(p);
  }
};
walk(root);
const decl = path.join(loader, "declarations");
for (const f of fs.readdirSync(decl)) if (f.endsWith(".d.ts")) files.push(path.join(decl, f));
const globals = path.join(app, "tools", ".globals.d.ts");
fs.writeFileSync(globals, "declare function setTimeout(cb: () => void, ms: number): number;\ndeclare function clearTimeout(id: number): void;\n");
files.push(globals);
const cfg = JSON.parse(fs.readFileSync(path.join(loader, "tsconfig.json"), "utf8")).compilerOptions;
const ets = cfg.ets;
delete cfg.ets;
const options = ts.convertCompilerOptionsFromJson({ ...cfg, lib: ["es2021"], noEmit: true, strict: true, noImplicitAny: true,
  // As DevEco builds it: a component's @Consume, @Link and @Prop fields have no initializer of their own.
  strictPropertyInitialization: false,
  baseUrl: sdk, paths: { "@kit.*": ["kits/@kit.*"], "@ohos.*": ["api/@ohos.*"] } }, app).options;
options.ets = ets;
options.packageManagerType = "ohpm";
const builder = ts.createEmitAndSemanticDiagnosticsBuilderProgram(files, options, ts.createIncrementalCompilerHost(options));
const problems = [...ts.ArkTSLinter_1_1.runArkTSLinter(builder, undefined, undefined, "ArkTS_1_1"),
  ...builder.getSemanticDiagnostics(), ...builder.getSyntacticDiagnostics()]
  .filter((d) => !d.file || d.file.fileName.startsWith(root));
for (const d of problems) {
  const p = d.file ? d.file.getLineAndCharacterOfPosition(d.start) : { line: 0 };
  const name = d.file ? path.relative(root, d.file.fileName) : "";
  console.log(`${name}:${p.line + 1} ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`);
}
fs.rmSync(globals, { force: true });
console.log(`HarmonyOS app: ${files.filter((f) => f.startsWith(root)).length} file(s), ${problems.length} problem(s)`);
process.exit(problems.length ? 1 : 0);
