#!/usr/bin/env bash
# Remove build caches and temporary files that have served their purpose.
# Never touches src/, data/, rework/, tests/ or anything tracked by git.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DRY=0
WITH_DIST=0
for arg in "$@"; do
    case "$arg" in
        -n | --dry-run) DRY=1 ;;
        --dist) WITH_DIST=1 ;;
        -h | --help)
            echo "usage: clean.sh [-n|--dry-run] [--dist]"
            exit 0
            ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

human() { du -sh "$1" 2>/dev/null | cut -f1; }
DROP=()

drop() { [ -e "$1" ] && DROP+=("$1"); }

# Cargo build artifacts. Deps stay in ~/.cargo, so a rebuild only recompiles this repo.
drop "$ROOT/target"
# Packaging staging tree and the downloaded appimagetool.
drop "$ROOT/packaging/build"
drop "$ROOT/packaging/.cache"
# Release images; rebuild with packaging/package.sh.
if [ "$WITH_DIST" = 1 ]; then drop "$ROOT/dist"; fi

# Python bytecode from the dossier tooling.
while IFS= read -r -d '' d; do drop "$d"; done < <(
    find "$ROOT" -type d -name __pycache__ -not -path "$ROOT/target/*" -print0 2>/dev/null
)
# Leftover profile dirs from tests, only this user's, only in TMPDIR.
while IFS= read -r -d '' d; do drop "$d"; done < <(
    find "${TMPDIR:-/tmp}" -maxdepth 1 -mindepth 1 -type d -name 'neoterm-*' -user "$(id -un)" -print0 2>/dev/null
)

total=0
for path in "${DROP[@]}"; do
    total=$((total + $(du -sk "$path" 2>/dev/null | cut -f1)))
    if [ "$DRY" = 1 ]; then
        printf 'would remove  %8s  %s\n' "$(human "$path")" "$path"
    else
        rm -rf -- "$path"
        printf 'removed                %s\n' "$path"
    fi
done

verb=$([ "$DRY" = 1 ] && echo 'would free' || echo 'freed')
awk -v k="$total" -v v="$verb" -v n="${#DROP[@]}" \
    'BEGIN { printf "\n%s %.1f MB across %d paths\n", v, k/1024, n }'
