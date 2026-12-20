#!/bin/sh
# check-file-sizes.test.sh - self-test for check-file-sizes.sh.
#
# Builds throwaway trees in a temp dir and asserts:
#   (a) a new Rust file over the 800-line limit fails,
#   (b) a file listed in the frozen baseline may shrink but not grow,
#   (c) the real tree passes.
# Cases that need loq are skipped with a message when loq is not installed.
# The temporary tree is removed on exit.
set -eu

script_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(dirname "$script_dir")
guard="$script_dir/check-file-sizes.sh"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/check-file-sizes-test.XXXXXX")
trap 'rm -rf "$tmp"' 0 HUP INT TERM

failures=0
work="$tmp/work"

# make_lines <file> <count> - write exactly <count> lines.
make_lines() {
    awk -v n="$2" 'BEGIN { for (i = 1; i <= n; i++) printf "// line %d\n", i }' > "$1"
}

# make_tree - fresh copy of the guard plus a small loq.toml to check against.
make_tree() {
    rm -rf "$work"
    mkdir -p "$work/scripts" "$work/src"
    cp "$guard" "$work/scripts/check-file-sizes.sh"
    cat > "$work/loq.toml" <<'EOF'
respect_gitignore = false

[[rules]]
path = "**/*.rs"
max_lines = 800

# A frozen-baseline entry: 900 lines today, may only shrink.
[[rules]]
path = "src/frozen.rs"
max_lines = 900
EOF
}

run_guard() {
    (cd "$work" && sh scripts/check-file-sizes.sh)
}

# loq colors its report even when piped; drop the escapes before matching.
strip_ansi() {
    esc=$(printf '\033')
    sed "s/${esc}\\[[0-9;]*m//g"
}

expect_pass() {
    desc=$1
    if output=$(run_guard 2>&1); then
        printf 'ok   - %s\n' "$desc"
    else
        printf 'FAIL - %s (expected the guard to pass)\n%s\n' "$desc" "$output"
        failures=$((failures + 1))
    fi
}

expect_fail() {
    desc=$1
    needle=$2
    if output=$(run_guard 2>&1); then
        printf 'FAIL - %s (expected the guard to fail)\n' "$desc"
        failures=$((failures + 1))
    elif ! printf '%s\n' "$output" | strip_ansi | grep -qF "$needle"; then
        printf 'FAIL - %s (guard failed but did not report %s)\n%s\n' \
            "$desc" "$needle" "$(printf '%s\n' "$output" | strip_ansi)"
        failures=$((failures + 1))
    else
        printf 'ok   - %s\n' "$desc"
    fi
}

# ---------------------------------------------------------------------------
# Cases.
# ---------------------------------------------------------------------------
if ! command -v loq >/dev/null 2>&1; then
    printf 'skip - loq-dependent cases (loq not installed; cargo install loq --version 0.2.0 --locked)\n'
else
    # (a) A new file over the limit fails; one at the limit passes.
    make_tree
    make_lines "$work/src/at-limit.rs" 800
    expect_pass "new file at the limit passes"
    make_lines "$work/src/new.rs" 801
    expect_fail "new file over the limit fails" "src/new.rs"

    # (b) A frozen-baseline file may shrink, but growing it fails.
    make_tree
    make_lines "$work/src/frozen.rs" 850
    expect_pass "frozen file below its baseline passes"
    make_lines "$work/src/frozen.rs" 901
    expect_fail "frozen file growing past its baseline fails" "src/frozen.rs"
fi

# (c) The real tree must be clean.
if command -v loq >/dev/null 2>&1; then
    if output=$(sh "$guard" 2>&1); then
        printf 'ok   - real tree passes\n'
    else
        printf 'FAIL - real tree (expected the guard to pass)\n%s\n' "$output"
        failures=$((failures + 1))
    fi
else
    printf 'skip - real tree (loq not installed)\n'
fi

# ---------------------------------------------------------------------------
# Summary.
# ---------------------------------------------------------------------------
if [ "$failures" -ne 0 ]; then
    printf '\n%d test(s) failed\n' "$failures"
    exit 1
fi
printf '\nall tests passed\n'
