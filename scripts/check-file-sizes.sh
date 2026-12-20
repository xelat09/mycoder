#!/bin/sh
# check-file-sizes.sh - file-size guard for mycoder.
#
# Enforces the 800-line limit on Rust sources configured in loq.toml. Files
# that were already over the limit when it was introduced are frozen at their
# current size in loq.toml; those numbers may only fall.
#
# Needs loq 0.2.0 (cargo install loq --version 0.2.0 --locked).
# Exit codes: 0 clean, 1 violation(s), 2 loq missing or failed to run.
set -eu

script_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(dirname "$script_dir")
config="$root/loq.toml"

if ! command -v loq >/dev/null 2>&1; then
    printf 'check-file-sizes: loq is not installed\n' >&2
    printf 'install it with: cargo install loq --version 0.2.0 --locked\n' >&2
    exit 2
fi

if [ ! -f "$config" ]; then
    printf 'check-file-sizes: missing %s\n' "$config" >&2
    exit 2
fi

# --no-cache keeps the guard from writing .loq_cache into the tree.
status=0
(cd "$root" && loq check --no-cache) || status=$?

case "$status" in
0)
    exit 0
    ;;
1)
    cat >&2 <<'EOF'

check-file-sizes: file-size limit exceeded.
Rust files are limited to 800 lines (see loq.toml). A file listed in the
frozen baseline may only shrink - never raise a limit or add a file.
Split the offending file by responsibility instead.
EOF
    exit 1
    ;;
*)
    printf 'check-file-sizes: loq failed to run (exit %s)\n' "$status" >&2
    exit 2
    ;;
esac
