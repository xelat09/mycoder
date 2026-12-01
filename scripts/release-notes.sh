#!/usr/bin/env bash
# Extract the section for the given version from CHANGELOG.md and print the GitHub Release body (Markdown).
#
#   scripts/release-notes.sh 0.1.40            # to stdout
#   scripts/release-notes.sh 0.1.40 > body.md  # release.yml passes this as body_path
#
# The body has a single source of truth: CHANGELOG.md (see docs/RELEASE.md). A missing or empty
# section fails with a non-zero exit so CI never publishes an empty release body.
set -euo pipefail

version="${1:?usage: release-notes.sh <version>  (do not include the v tag prefix)}"
version="${version#v}"
changelog="$(cd "$(dirname "$0")/.." && pwd)/CHANGELOG.md"

if [ ! -f "$changelog" ]; then
  echo "release-notes.sh: CHANGELOG.md not found at repository root" >&2
  exit 1
fi

section="$(awk -v ver="$version" '
  /^## \[/ {
    if (inside) exit
    if ($0 ~ "^## \\[" ver "\\]") { inside = 1; next }
  }
  inside { print }
' "$changelog")"

if [ -z "$(printf '%s' "$section" | tr -d '[:space:]')" ]; then
  echo "release-notes.sh: no ## [$version] section in CHANGELOG.md — add one before tagging (see docs/RELEASE.md)" >&2
  exit 1
fi

# Drop leading and trailing blank lines
printf '%s\n' "$section" | awk 'NF { seen = 1 } seen' | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}'

cat <<FOOTER

---

### Install

There is no packaged binary yet — build from source: \`cargo run -p mycoder\` (see the README). Linux (Wayland / X11) only.

Full history: [CHANGELOG.md](CHANGELOG.md) · License: AGPL-3.0-or-later
FOOTER
