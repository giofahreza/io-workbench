// Prefix root-relative links so the site also works in a subfolder, such as
// https://thecode.id/io-workbench/. GitHub Pages reports an empty base path when
// the repository has its own custom domain, and then nothing changes.
//
// Usage: node scripts/apply-pages-base.mjs <site-directory> [base-path]
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { extname, join } from "node:path";

const [siteDirectory, basePath = ""] = process.argv.slice(2);

if (!siteDirectory) {
  throw new Error("Usage: node scripts/apply-pages-base.mjs <site-directory> [base-path]");
}

if (basePath && !/^(\/[A-Za-z0-9._-]+)+$/.test(basePath)) {
  throw new Error(`Unsupported base path: ${basePath}`);
}

const prefix = (pattern) => [pattern, `$1${basePath}/`];
const cssUrl = prefix(/(\burl\(["']?)\/(?!\/)/g);
const rules = {
  ".html": [
    cssUrl,
    prefix(/(\s(?:href|src|srcset|poster|action)=")\/(?!\/)/g),
    prefix(/(\bcontent="\d+;\s*url=)\/(?!\/)/g),
    prefix(/(\blocation\.replace\(["'`])\/(?!\/)/g),
  ],
  ".css": [cssUrl],
  ".js": [prefix(/(["'`])\/(?=(?:docs|landing|app)\b)/g), prefix(/(\.href = ["'])\/(?=["'])/g)],
  ".json": [prefix(/("href":\s*")\/(?!\/)/g)],
};

let changedFiles = 0;

if (basePath) {
  for (const entry of readdirSync(siteDirectory, { recursive: true, withFileTypes: true })) {
    const fileRules = entry.isFile() && rules[extname(entry.name)];
    if (!fileRules) continue;

    const path = join(entry.parentPath ?? entry.path, entry.name);
    const source = readFileSync(path, "utf8");
    const result = fileRules.reduce((text, [pattern, replacement]) => text.replace(pattern, replacement), source);
    if (result !== source) {
      writeFileSync(path, result);
      changedFiles += 1;
    }
  }
}

console.log(`Base path "${basePath || "/"}": updated ${changedFiles} files.`);
