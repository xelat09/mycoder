#!/bin/sh
# check-docs.sh - doc-truth guard for mycoder.
#
# Fails loudly when the documentation drifts from the tree:
#   1. LINKS    - relative Markdown links in README.md, FEATURES.md and docs/*.md
#                 must resolve on disk (anchors stripped, external URLs skipped,
#                 fenced code blocks ignored).
#   2. CRATE MAP - every workspace package from `cargo metadata --no-deps` must be
#                 named in docs/ARCHITECTURE.md, and the stale count
#                 "All 28 members" must be gone.
#   3. BANNED   - stale strings that must not reappear in the docs.
#   4. DELETED  - machinery that was removed must stay removed and unreferenced
#                 from .github/ and docs/. (scripts/ is NOT scanned: this guard
#                 itself contains those names as literals.)
#   5. AGENTS   - AGENTS.md must exist and must not be the Chat-mode prompt that
#                 older mycoder builds wrote over it.
#
# Prints one line per finding plus a summary; exits 1 if there is any finding.
# Needs only POSIX sh, python3 and coreutils.
set -eu

# The tree under test is the parent of this script's directory, so the guard can
# be run against a copied tree by invoking the copy's scripts/check-docs.sh.
script_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(dirname "$script_dir")

status=0
python3 - "$root" <<'PY' || status=$?
import glob
import json
import os
import re
import subprocess
import sys

root = sys.argv[1]
findings = []
seen = set()


def rel(path):
    return os.path.relpath(path, root)


def add(kind, path, line, detail, key=None):
    """Record one finding; identical (path, line, key) findings are merged."""
    dedupe = (path, line, key if key is not None else detail)
    if dedupe in seen:
        return
    seen.add(dedupe)
    where = rel(path)
    if line:
        where = "%s:%d" % (where, line)
    findings.append("%-10s %s: %s" % (kind, where, detail))


def read_lines(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as fh:
            return fh.readlines()
    except OSError:
        return None


def scan_strings(path, needles, kind="BANNED"):
    lines = read_lines(path)
    if lines is None:
        return
    for lineno, line in enumerate(lines, 1):
        for needle in needles:
            if needle in line:
                add(kind, path, lineno, 'stale string "%s"' % needle, key=needle)


readme = os.path.join(root, "README.md")
features = os.path.join(root, "FEATURES.md")
architecture = os.path.join(root, "docs", "ARCHITECTURE.md")
docs = sorted(glob.glob(os.path.join(root, "docs", "*.md")))
doc_files = [readme, features] + docs

# ---------------------------------------------------------------------------
# 1. LINKS - every relative Markdown link in the checked docs resolves.
# ---------------------------------------------------------------------------
LINK_RE = re.compile(r"!?\[[^\]]*\]\(\s*(<[^>]+>|[^)\s]+)")
REF_DEF_RE = re.compile(r"^\s{0,3}\[[^\]]+\]:\s*(\S+)")
FENCE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})")


def is_skipped_target(target):
    # Pure anchor, any URI scheme (http(s), mailto, tel, ...), absolute path.
    if not target or target.startswith("#") or target.startswith("/"):
        return True
    return re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target) is not None


for doc in doc_files:
    lines = read_lines(doc)
    if lines is None:
        continue
    fence = None  # opening fence marker while inside a fenced code block
    for lineno, line in enumerate(lines, 1):
        fence_match = FENCE_RE.match(line)
        if fence is not None:
            # A closing fence uses the same character and at least the same length.
            if (fence_match
                    and fence_match.group(1)[0] == fence[0]
                    and len(fence_match.group(1)) >= len(fence)):
                fence = None
            continue
        if fence_match:
            fence = fence_match.group(1)
            continue

        targets = LINK_RE.findall(line) + REF_DEF_RE.findall(line)
        for target in targets:
            target = target.strip("<>")
            if is_skipped_target(target):
                continue
            path = target.split("#", 1)[0]  # strip #anchor
            if not path:
                continue
            resolved = os.path.normpath(
                os.path.join(os.path.dirname(doc), path))
            if not os.path.exists(resolved):
                add("LINK", doc, lineno,
                    '"%s" does not resolve (looked for %s)' % (target, rel(resolved)))

# ---------------------------------------------------------------------------
# 2. CRATE MAP - every workspace package is documented in ARCHITECTURE.md.
# ---------------------------------------------------------------------------
packages = []
cargo = subprocess.run(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"],
    cwd=root, capture_output=True, text=True)
if cargo.returncode != 0:
    last = (cargo.stderr.strip().splitlines() or ["unknown error"])[-1]
    add("CRATE-MAP", os.path.join(root, "Cargo.toml"), None,
        "cargo metadata failed: %s" % last)
else:
    try:
        packages = [p["name"] for p in json.loads(cargo.stdout)["packages"]]
    except (ValueError, KeyError) as exc:
        packages = []
        add("CRATE-MAP", os.path.join(root, "Cargo.toml"), None,
            "cannot parse cargo metadata: %s" % exc)

architecture_text = None
lines = read_lines(architecture)
if lines is None:
    add("CRATE-MAP", architecture, None, "file is missing")
else:
    architecture_text = "".join(lines)

if architecture_text is not None:
    for name in packages:
        # Token-ish match: `ui` must not be satisfied by the word "build".
        pattern = r"(?<![A-Za-z0-9_])%s(?![A-Za-z0-9_])" % re.escape(name)
        if not re.search(pattern, architecture_text):
            add("CRATE-MAP", architecture, None,
                'workspace package "%s" is not documented' % name)
    for lineno, line in enumerate(lines, 1):
        if "All 28 members" in line:
            add("CRATE-MAP", architecture, lineno,
                'stale member count "All 28 members"', key="All 28 members")

# ---------------------------------------------------------------------------
# 3. BANNED STALE STRINGS.
# ---------------------------------------------------------------------------
GENERAL_BANNED = ["gpui-fast 0.1.19", "All 28 members", "locales/ja.yml"]
for doc in doc_files:
    scan_strings(doc, GENERAL_BANNED)

scan_strings(architecture, ["Turso"])

for doc in [readme] + docs:
    scan_strings(doc, ["AGPL"])

# ---------------------------------------------------------------------------
# 4. DELETED MACHINERY - gone from disk and unreferenced.
# ---------------------------------------------------------------------------
DELETED_FILES = [
    "CHANGELOG.md",
    "scripts/release-notes.sh",
    "scripts/check-license-boundary.sh",
]
for rel_path in DELETED_FILES:
    path = os.path.join(root, rel_path)
    if os.path.exists(path):
        add("DELETED", path, None, "file must not exist")

DELETED_NAMES = ["CHANGELOG.md", "release-notes.sh", "check-license-boundary.sh"]
for scan_dir in [".github", "docs"]:
    base = os.path.join(root, scan_dir)
    if not os.path.isdir(base):
        continue
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames.sort()
        for name in sorted(filenames):
            path = os.path.join(dirpath, name)
            lines = read_lines(path)
            if lines is None:
                continue
            for lineno, line in enumerate(lines, 1):
                for needle in DELETED_NAMES:
                    if needle in line:
                        add("DELETED", path, lineno,
                            'references removed "%s"' % needle, key=needle)

# ---------------------------------------------------------------------------
# 5. AGENTS.md - the agent guide must stay the agent guide.
#    Older mycoder builds wrote their Chat-mode prompt into the AGENTS.md of the
#    chat folder on every send, and this repository was once used as a chat
#    folder. That writer is gone (chat_core::preset), but the file must not
#    come back.
# ---------------------------------------------------------------------------
AGENTS_BANNED = [
    "Managed by mycoder Chat mode",
    "# mycoder Chat mode",
    "You are the assistant in the Chat mode of mycoder",
]
agents_md = os.path.join(root, "AGENTS.md")
if read_lines(agents_md) is None:
    add("AGENTS", agents_md, None, "file is missing")
else:
    scan_strings(agents_md, AGENTS_BANNED, kind="AGENTS")

# ---------------------------------------------------------------------------
# Report.
# ---------------------------------------------------------------------------
for finding in findings:
    print(finding)

if findings:
    print("check-docs: %d finding(s)" % len(findings))
    sys.exit(1)
print("check-docs: OK")
PY
exit "$status"
