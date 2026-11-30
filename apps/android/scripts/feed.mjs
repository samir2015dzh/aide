#!/usr/bin/env node
// The Android app's update feed (工单 #192, docs/android-app.md §6.2), beside the APK it names:
//   node apps/android/scripts/feed.mjs <apk> <version>
//   → RELEASES-android.json      {version, url, sha256, size, notesUrl}
//   → RELEASES-android.json.sig  with RELEASE_SIGNING_KEY_FILE: its signature by the release key
// The app reads the latest release's feed, checks the signature with the release key's public half
// (scripts/release-pubkey.pem, built into it) and the APK against sha256 and size before installing it.
// The signature is made as the Windows app's feed's (apps/desktop/scripts/package-win.mjs): ECDSA P-256
// with SHA-256, DER-encoded, which `openssl dgst -sha256 -verify` and Java's SHA256withECDSA check.
//
// Environment:
//   RELEASE_SIGNING_KEY_FILE   the release key (ECDSA P-256, PEM); without it the feed is not signed
//   AIDE_RELEASE_URL           where the release's files are downloaded from (default: the release of <version>)
import { createHash, sign } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const [apk, given] = process.argv.slice(2);
if (!apk || !given) {
  console.error("usage: feed.mjs <apk> <version>");
  process.exit(2);
}
const version = given.replace(/^v/, "");
// The versions the app takes (model/AppUpdate.kt): a release's, as tagged.
if (!/^\d{1,9}\.\d{1,9}\.\d{1,9}(?:-[0-9A-Za-z.-]+)?$/.test(version)) throw new Error(`version: ${given} is not a release's`);
const bytes = fs.readFileSync(apk);
const releaseURL = process.env.AIDE_RELEASE_URL || `https://github.com/samir2015dzh/aide/releases/download/v${version}`;
const feed = path.join(path.dirname(apk), "RELEASES-android.json");
fs.writeFileSync(feed, JSON.stringify({
  version,
  url: `${releaseURL}/${encodeURIComponent(path.basename(apk))}`,
  sha256: createHash("sha256").update(bytes).digest("hex"),
  size: bytes.length,
  notesUrl: `https://github.com/samir2015dzh/aide/releases/tag/v${version}`,
}, null, 2) + "\n");
console.log(`✓ ${feed}`);
if (process.env.RELEASE_SIGNING_KEY_FILE) {
  fs.writeFileSync(`${feed}.sig`, sign("sha256", fs.readFileSync(feed), fs.readFileSync(process.env.RELEASE_SIGNING_KEY_FILE, "utf8")));
  console.log(`✓ ${feed}.sig`);
} else {
  // A signature left from an earlier run would not be this feed's.
  fs.rmSync(`${feed}.sig`, { force: true });
}
