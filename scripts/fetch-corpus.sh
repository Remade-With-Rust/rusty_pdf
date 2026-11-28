#!/usr/bin/env bash
# Fetch the pdf.js test corpus, pinned to one commit, into corpus/pdfjs.
#
# The pin is the one Freehold PDF uses (pdfcraft xtask/src/corpus.rs), so
# numbers measured here are comparable with its baseline of 963 of 983 files.
# The corpus is never committed: its files keep their own terms.
#
# The files are untrusted input. They live in their own directory and are
# only ever read as data.
set -euo pipefail

COMMIT=5d923c9600b1da6772cca2e167356b13b8a9aa9e
MANIFEST_SHA256=692bfde052a16b191314da14e770178436b7c412f29d3d6cc0d9824b1e6be494
FILES=1455

root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$root/corpus/pdfjs"

if [ ! -d "$dir/.git" ]; then
  mkdir -p "$dir"
  git -C "$dir" init -q
  git -C "$dir" remote add origin https://github.com/mozilla/pdf.js.git
fi
# No line-ending conversion: the manifest hashes the bytes git stored.
git -C "$dir" config core.autocrlf false
git -C "$dir" config core.symlinks false
# Cone mode, and no leading slash: Git Bash on Windows rewrites an argument
# that starts with one into a Windows path.
git -C "$dir" sparse-checkout set test/pdfs
git -C "$dir" fetch -q --depth 1 --filter=blob:none origin "$COMMIT"
git -C "$dir" checkout -q --force FETCH_HEAD

cd "$dir/test/pdfs"
count=$(find . -type f | wc -l)
digest=$(find . -type f | sed 's|^\./||' | LC_ALL=C sort | while IFS= read -r f; do
  printf '%s  %s\n' "$(sha256sum "$f" | cut -d' ' -f1)" "$f"
done | sha256sum | cut -d' ' -f1)
echo "files: $count (pin: $FILES)"
echo "manifest sha256: $digest"
if [ "$count" != "$FILES" ] || [ "$digest" != "$MANIFEST_SHA256" ]; then
  echo "MISMATCH with the pin ($MANIFEST_SHA256)" >&2
  exit 1
fi
echo "verified at $COMMIT"
