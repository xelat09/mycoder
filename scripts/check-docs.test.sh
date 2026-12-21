#!/bin/sh
# check-docs.test.sh - self-test for check-docs.sh.
#
# Copies the checked files into a temporary tree, verifies the guard passes on
# the clean copy, then injects one problem at a time (broken link, undocumented
# crate, banned stale string, reference to deleted machinery, an AGENTS.md that
# was overwritten with the Chat prompt or deleted) and asserts the guard fails
# and reports it. Finally asserts the guard passes on the real tree.
# The temporary tree is removed on exit.
set -eu

script_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(dirname "$script_dir")
guard="$script_dir/check-docs.sh"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/check-docs-test.XXXXXX")
trap 'rm -rf "$tmp"' 0 HUP INT TERM

pristine="$tmp/pristine"
work="$tmp/work"
failures=0

# ---------------------------------------------------------------------------
# Fixtures: the docs, AGENTS.md, .github and the guard itself, plus a cargo stand-in.
# ---------------------------------------------------------------------------
mkdir -p "$pristine/scripts"
cp "$root/README.md" "$root/FEATURES.md" "$root/AGENTS.md" "$pristine/"
cp -R "$root/docs" "$pristine/docs"
cp -R "$root/.github" "$pristine/.github"
cp "$guard" "$pristine/scripts/check-docs.sh"
# docs/PERF.md links to these two; the link check needs them in the copied tree.
cp "$root/scripts/startup-time.sh" "$root/scripts/memory-usage.sh" "$pristine/scripts/"

# Snapshot the real workspace metadata; the fake cargo just cats it back so the
# copied tree needs no Cargo.toml or crates/.
(cd "$root" && cargo metadata --no-deps --format-version 1) > "$tmp/metadata.json"

# Same metadata plus a package that ARCHITECTURE.md does not mention.
python3 - "$tmp/metadata.json" "$tmp/metadata-phantom.json" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as fh:
    data = json.load(fh)
data["packages"].append({"name": "phantom_crate"})
with open(sys.argv[2], "w", encoding="utf-8") as fh:
    json.dump(data, fh)
PY

fakebin="$tmp/bin"
mkdir -p "$fakebin"
cat > "$fakebin/cargo" <<'EOF'
#!/bin/sh
# Stand-in cargo: ignore arguments and print the metadata chosen by the test.
cat "$FAKE_METADATA"
EOF
chmod +x "$fakebin/cargo"

# ---------------------------------------------------------------------------
# Helpers.
# ---------------------------------------------------------------------------
reset_tree() {
    rm -rf "$work"
    cp -R "$pristine" "$work"
}

run_guard() {
    # $1 = metadata JSON the fake cargo should print.
    PATH="$fakebin:$PATH" FAKE_METADATA="$1" sh "$work/scripts/check-docs.sh"
}

expect_pass() {
    desc=$1
    metadata=$2
    if output=$(run_guard "$metadata" 2>&1); then
        printf 'ok   - %s\n' "$desc"
    else
        printf 'FAIL - %s (expected the guard to pass)\n%s\n' "$desc" "$output"
        failures=$((failures + 1))
    fi
}

expect_fail() {
    desc=$1
    metadata=$2
    needle=$3
    if output=$(run_guard "$metadata" 2>&1); then
        printf 'FAIL - %s (expected the guard to fail)\n' "$desc"
        failures=$((failures + 1))
    elif ! printf '%s\n' "$output" | grep -qF "$needle"; then
        printf 'FAIL - %s (guard failed but did not report %s)\n%s\n' \
            "$desc" "$needle" "$output"
        failures=$((failures + 1))
    else
        printf 'ok   - %s\n' "$desc"
    fi
}

# ---------------------------------------------------------------------------
# Cases.
# ---------------------------------------------------------------------------
reset_tree
expect_pass "clean copy passes" "$tmp/metadata.json"

# (a) A relative Markdown link that does not resolve.
reset_tree
printf '\nBroken link: [nowhere](docs/DOES-NOT-EXIST.md)\n' >> "$work/README.md"
expect_fail "broken relative link" "$tmp/metadata.json" "DOES-NOT-EXIST.md"

# (b) A workspace package missing from docs/ARCHITECTURE.md.
reset_tree
expect_fail "crate missing from ARCHITECTURE.md" \
    "$tmp/metadata-phantom.json" "phantom_crate"

# (c) A banned stale string.
reset_tree
printf '\nOld pin: gpui-fast 0.1.19\n' >> "$work/FEATURES.md"
expect_fail "banned stale string" "$tmp/metadata.json" "gpui-fast 0.1.19"

# (d) A reference to deleted machinery.
reset_tree
printf '\nSee CHANGELOG.md for history.\n' >> "$work/docs/RELEASE.md"
expect_fail "reference to deleted machinery" "$tmp/metadata.json" "CHANGELOG.md"

# (e) AGENTS.md overwritten with the Chat-mode prompt of an older mycoder.
reset_tree
printf '%s\n' '<!-- Managed by mycoder Chat mode. mycoder rewrites this file on every send. -->' \
    '# mycoder Chat mode' '' 'rules' > "$work/AGENTS.md"
expect_fail "AGENTS.md overwritten with the Chat prompt" \
    "$tmp/metadata.json" "Managed by mycoder Chat mode"

# (f) AGENTS.md deleted.
reset_tree
rm "$work/AGENTS.md"
expect_fail "AGENTS.md missing" "$tmp/metadata.json" "file is missing"

# The real tree must be clean (this runs the real cargo).
if output=$(sh "$guard" 2>&1); then
    printf 'ok   - real tree passes\n'
else
    printf 'FAIL - real tree (expected the guard to pass)\n%s\n' "$output"
    failures=$((failures + 1))
fi

# ---------------------------------------------------------------------------
# Summary.
# ---------------------------------------------------------------------------
if [ "$failures" -ne 0 ]; then
    printf '\n%d test(s) failed\n' "$failures"
    exit 1
fi
printf '\nall tests passed\n'
