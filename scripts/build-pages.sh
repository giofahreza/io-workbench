#!/usr/bin/env bash
# Assemble the public landing and docs site.
#
# Usage: scripts/build-pages.sh <output-directory> [base-path]
# The base path is the folder the site is served from, such as /workbench.
set -euo pipefail

mkdir -p "${1:?Usage: scripts/build-pages.sh <output-directory> [base-path]}"
site_dir="$(cd "$1" && pwd)"
base_path="${2:-}"
cd "$(dirname "$0")/.."

mkdir -p "$site_dir/app" "$site_dir/styles" "$site_dir/icons" "$site_dir/fonts" "$site_dir/images" "$site_dir/landing"

cp crates/iowb-ui/static/landing.html "$site_dir/index.html"
# Keep the application server's historical /landing route usable in
# the static site as well, while the site root is the canonical
# landing page.
cp crates/iowb-ui/static/landing.html "$site_dir/landing/index.html"
cp crates/iowb-ui/static/docs.html "$site_dir/docs.html"
cp -R crates/iowb-ui/static/docs "$site_dir/docs"
cp crates/iowb-ui/static/app/landing-theme.js "$site_dir/app/"
cp crates/iowb-ui/static/app/landing.js "$site_dir/app/"
cp crates/iowb-ui/static/app/docs.js "$site_dir/app/"
cp crates/iowb-ui/static/styles/landing.css "$site_dir/styles/"
cp crates/iowb-ui/static/styles/docs.css "$site_dir/styles/"
cp crates/iowb-ui/static/styles/brand.css "$site_dir/styles/"
cp -R crates/iowb-ui/static/fonts/ibm-plex "$site_dir/fonts/ibm-plex"
cp -R crates/iowb-ui/static/images/landing "$site_dir/images/landing"
cp crates/iowb-ui/static/icon.svg "$site_dir/"
cp crates/iowb-ui/static/brand-mark.svg "$site_dir/"
cp crates/iowb-ui/static/brand-loader.svg "$site_dir/"
cp crates/iowb-ui/static/openapi.json "$site_dir/"
cp crates/iowb-ui/static/icons/codex-white.svg "$site_dir/icons/"
cp crates/iowb-ui/static/icons/claude-white.svg "$site_dir/icons/"
cp crates/iowb-ui/static/icons/gemini-ai-icon.svg "$site_dir/icons/"
touch "$site_dir/.nojekyll"
node scripts/apply-pages-base.mjs "$site_dir" "$base_path"

test -f "$site_dir/index.html"
test -f "$site_dir/landing/index.html"
test -f "$site_dir/docs/index.html"
test -f "$site_dir/docs/search-index.json"
test -f "$site_dir/app/landing-theme.js"
test -f "$site_dir/app/landing.js"
test -f "$site_dir/app/docs.js"
test -f "$site_dir/styles/landing.css"
test -f "$site_dir/styles/docs.css"
test -f "$site_dir/styles/brand.css"
test -f "$site_dir/fonts/ibm-plex/IBMPlexSans-Regular-Latin1.woff2"
test -f "$site_dir/fonts/ibm-plex/IBMPlexMono-Regular-Latin1.woff2"
test -f "$site_dir/fonts/ibm-plex/LICENSE.txt"
test -f "$site_dir/images/landing/workbench-chat-dark-20260907.webp"
test -f "$site_dir/images/landing/workbench-chat-dark-mobile-20260907.webp"
test -f "$site_dir/images/landing/provider-picker-dark-20260907.webp"
test -f "$site_dir/images/landing/provider-picker-dark-mobile-20260907.webp"
test -f "$site_dir/images/landing/database-query-dark-20260907.webp"
test -f "$site_dir/images/landing/database-query-dark-mobile-20260907.webp"
test -f "$site_dir/images/landing/terminal-session-dark-20260907.webp"
test -f "$site_dir/images/landing/terminal-session-dark-mobile-20260907.webp"
test -f "$site_dir/icon.svg"
test -f "$site_dir/brand-mark.svg"
test -f "$site_dir/brand-loader.svg"
