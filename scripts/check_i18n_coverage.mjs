#!/usr/bin/env node
// Re-check i18n coverage: every literal key passed to `t("...")` in the client,
// plugs and plug-api sources must have an entry in client/i18n/zh.ts.
//
// Usage: node scripts/check_i18n_coverage.mjs
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(import.meta.dirname, "..");
const DICTIONARY = path.join(ROOT, "client/i18n/zh.ts");
const SEARCH_DIRS = ["client", "plugs", "plug-api"];
const EXTS = new Set([".ts", ".tsx"]);
const SKIP_DIRS = new Set([
  "node_modules",
  "dist",
  "client_bundle",
  ".git",
  "e2e",
  "browser-tests",
]);

function walk(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      walk(path.join(dir, entry.name), out);
    } else if (EXTS.has(path.extname(entry.name))) {
      out.push(path.join(dir, entry.name));
    }
  }
  return out;
}

/** Parse one JS string literal starting at `start` (which must be a quote). */
function readStringLiteral(src, start) {
  const quote = src[start];
  let value = "";
  let i = start + 1;
  while (i < src.length) {
    const c = src[i];
    if (c === "\\") {
      const next = src[i + 1];
      switch (next) {
        case "n":
          value += "\n";
          break;
        case "t":
          value += "\t";
          break;
        case "r":
          value += "\r";
          break;
        default:
          value += next;
      }
      i += 2;
      continue;
    }
    if (c === quote) return { value, end: i + 1 };
    value += c;
    i++;
  }
  return undefined;
}

/** Find the end of a call's argument list, given the index of its `(`. */
function findCallEnd(src, openParen) {
  let depth = 0;
  let i = openParen;
  while (i < src.length) {
    const c = src[i];
    if (c === '"' || c === "'" || c === "`") {
      const literal = readStringLiteral(src, i);
      if (!literal) return -1;
      i = literal.end;
      continue;
    }
    if (c === "(") depth++;
    else if (c === ")") {
      depth--;
      if (depth === 0) return i;
    }
    i++;
  }
  return -1;
}

const files = SEARCH_DIRS.flatMap((d) => walk(path.join(ROOT, d)));
const keys = new Set();
const dynamic = [];
const perFile = new Map();

for (const file of files) {
  if (/\.test\.tsx?$/.test(file)) continue;
  const src = fs.readFileSync(file, "utf8");
  const found = new Set();
  const re = /(?<![\w$.])t\(/g;
  let match;
  while ((match = re.exec(src))) {
    const openParen = match.index + 1;
    const closeParen = findCallEnd(src, openParen);
    if (closeParen === -1) continue;
    const args = src.slice(openParen + 1, closeParen).trim();
    if (args.startsWith('"') || args.startsWith("'")) {
      const literal = readStringLiteral(args, 0);
      if (literal) {
        keys.add(literal.value);
        found.add(literal.value);
      }
    } else if (args.length > 0) {
      const line = src.slice(0, match.index).split("\n").length;
      dynamic.push(
        `${path.relative(ROOT, file)}:${line} t(${args.split("\n")[0].slice(0, 60)})`,
      );
    }
  }
  if (found.size > 0) perFile.set(path.relative(ROOT, file), found);
}

// Dictionary keys: a flat object literal of `"key": "value"` / `key: "value"`.
const dictSrc = fs.readFileSync(DICTIONARY, "utf8");
const dictKeys = new Set();
{
  const re =
    /^\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|([A-Za-z_$][\w$]*))\s*:/gm;
  let m;
  while ((m = re.exec(dictSrc))) {
    const quoted = m[1] ?? m[2];
    dictKeys.add(quoted !== undefined ? quoted.replace(/\\(.)/g, "$1") : m[3]);
  }
}

// Keys that reach t() through a variable rather than a literal: label arrays,
// label maps and builtin-view metadata rendered via the navigator's
// `viewText()`/`t(action.label)`. A literal-only scan cannot see these, so they
// are listed explicitly and asserted against the dictionary too.
const DYNAMIC_KEYS = [
  // Space settings sections (client/dashboard/space_settings.ts).
  "General",
  "Access",
  "Revisions",
  "Advanced",
  // Admin sections (client/dashboard/routes.ts).
  "Server",
  "Authentication",
  "Runtimes",
  // Git connect-request frequencies (client/dashboard/components/GitSyncPage.tsx).
  "Every minute",
  "Every 5 minutes",
  "Hourly",
  "Only when this space changes",
  // Automatic-commit presets (client/dashboard/components/SpaceForm.tsx).
  "Responsive — about 30 seconds",
  "Balanced — about 2 minutes",
  "Relaxed — about 5 minutes",
  // Access grid roles (client/dashboard/components/AccessGrid.tsx).
  "Read",
  "Write",
  // Git sync error copy (client/dashboard/git_sync_copy.ts).
  "Could not reach the remote host.",
  "The credentials don't have access to the remote.",
  "No git remote is configured for this space yet.",
  "The push was rejected — the remote has changes this space doesn't have yet.",
  "The remote already contains history unrelated to this space.",
  "Sync failed — check the space's git settings.",
  "The connection test failed.",
  // Revision preview tabs (client/navigator/ui/components/revision_preview.tsx).
  "Diff",
  "Content",
  // Editor gutter diff actions (client/codemirror/gutter_diff.ts).
  "View commit",
  "View changes",
  // Builtin navigator view titles/labels/placeholders/actions.
  "Anchors",
  "Anchor",
  "Commands",
  "Command",
  "Run",
  "Pages",
  "Page",
  "Meta",
  "Meta page",
  "Documents",
  "Document",
  "All",
  "Page or document",
  "Space",
  "Open",
  "New page here",
  "Rename",
  "Delete",
  "Page History",
  "Space History",
  "Search commit message or author",
  "Git status",
  "Git conflicts",
  "Sync now",
  "Review conflicts",
  "No unresolved Git conflicts. Open Git status for sync progress.",
  "Keep This space",
  "Keep Remote repository",
  "Keep deletion",
  "Keep edited version",
  "Download This space",
  "Download Remote repository",
  // Dock placement menu (client/navigator/ui/components/dock_menu.tsx).
  "Top of page",
  "Bottom of page",
  "Left sidebar",
  "Right sidebar",
  "Bottom panel",
  "Modal window",
  // Progress indicator labels (client/components/top_bar.tsx).
  "sync progress",
  "index progress",
  // Configuration Manager tabs (plugs/configuration-manager/ui/components/app.tsx).
  "Configuration",
  "Keyboard Shortcuts",
  "Libraries",
];

const missing = [...keys].filter((k) => !dictKeys.has(k)).sort();
const missingDynamic = DYNAMIC_KEYS.filter((k) => !dictKeys.has(k)).sort();
const unused = [...dictKeys].filter((k) => !keys.has(k)).sort();

console.log(`Source files scanned:            ${files.length}`);
console.log(`Files calling t():               ${perFile.size}`);
console.log(`Distinct literal keys in source: ${keys.size}`);
console.log(`Dynamic (non-literal) t() calls: ${dynamic.length}`);
console.log(`Curated dynamic keys checked:    ${DYNAMIC_KEYS.length}`);
console.log(`Dictionary entries in zh.ts:     ${dictKeys.size}`);
console.log(`Missing literal keys:            ${missing.length}`);
console.log(`Missing curated dynamic keys:    ${missingDynamic.length}`);
console.log(`In dictionary but unused:        ${unused.length}`);

if (missing.length > 0) {
  console.log("\nMISSING (literal):");
  for (const key of missing) console.log(`  ${JSON.stringify(key)}`);
}
if (missingDynamic.length > 0) {
  console.log("\nMISSING (dynamic):");
  for (const key of missingDynamic) console.log(`  ${JSON.stringify(key)}`);
}
if (process.argv.includes("--unused") && unused.length > 0) {
  console.log("\nUNUSED (informational; server-provided keys live here too):");
  for (const key of unused) console.log(`  ${JSON.stringify(key)}`);
}
if (process.argv.includes("--dynamic") && dynamic.length > 0) {
  console.log("\nDYNAMIC:");
  for (const d of dynamic) console.log(`  ${d}`);
}

process.exit(missing.length === 0 && missingDynamic.length === 0 ? 0 : 1);
