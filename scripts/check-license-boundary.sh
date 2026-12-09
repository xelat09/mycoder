#!/usr/bin/env bash
# Keep strong-copyleft dependencies explicit. cargo-deny ignores workspace packages when
# licenses.private.ignore=true; this guard makes sure no external GPL/AGPL crate slips in
# through the crates.io dependency graph (gpui-fast is Apache-2.0).
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
metadata_file="$(mktemp)"
trap 'rm -f "$metadata_file"' EXIT

cargo metadata --format-version 1 >"$metadata_file"

unexpected="$(
  jq -r --arg root "$repo_root" '
    .packages[]
    # cargo-deny handles SPDX alternatives such as `Apache-2.0 OR GPL-2.0-only` by selecting an
    # allowed branch. This guard is for packages whose declared license is the strong-copyleft
    # license itself, which private.ignore could otherwise hide.
    | select((.license // "") as $license
        | $license == "GPL-3.0-only"
          or $license == "GPL-3.0-or-later"
          or $license == "AGPL-3.0-only"
          or $license == "AGPL-3.0-or-later")
    # The workspace AGPL crates are expected; every other strong-copyleft package is not.
    | select(
        (
          .source == null
          and .license == "AGPL-3.0-or-later"
          and (.manifest_path | startswith($root + "/crates/"))
        )
        | not
      )
    | "\(.name)\t\(.license // "<none>")\t\(.source // "workspace")"
  ' "$metadata_file"
)"

if [[ -n "$unexpected" ]]; then
  echo "Unexpected GPL/AGPL dependency boundary:" >&2
  echo "$unexpected" >&2
  exit 1
fi

echo "copyleft boundary ok: workspace AGPL only, no external GPL/AGPL dependencies"
