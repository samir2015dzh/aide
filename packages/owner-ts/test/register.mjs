// The library's imports name no extension (ArkTS's compiler, TypeScript 4.x, refuses ".ts" in them); Node's type
// stripping needs the file: a relative import without one is resolved to its ".ts" file.
import { register } from "node:module";

register("data:text/javascript," + encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if ((specifier.startsWith("./") || specifier.startsWith("../")) && !/\\.[cm]?[jt]s$/.test(specifier)) {
    return next(specifier + ".ts", context);
  }
  return next(specifier, context);
}`));
