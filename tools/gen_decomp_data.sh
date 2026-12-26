#!/usr/bin/env bash
# Regenerates prime_defs/layouts/ and prime_defs/symbols/ with the
# scripts/export_types.py and scripts/export_data_symbols.py of prime-decomp (GM8*
# versions) and echoes-decomp (G2M*).
#
# Usage: tools/gen_decomp_data.sh [VERSION...]    (default: all GameCube revisions)
#
# Environment:
#   DECOMP         prime-decomp checkout                 (default: ../prime-decomp)
#   ECHOES_DECOMP  echoes-decomp checkout                (default: ../echoes-decomp)
#   DTK            decomp-toolkit source dir or binary, passed to configure.py --dtk
#                  (default: the release each decomp pins; needs `dwarf types`, v1.9.0+)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

if [ $# -gt 0 ]; then
  versions=("$@")
else
  versions=(GM8E01_00 GM8E01_01 GM8E01_48 GM8P01_00 GM8J01_00 GM8E01_02 G2ME01 G2MP01 G2MJ01)
fi

configure_args=()
if [ -n "${DTK:-}" ]; then
  configure_args+=(--dtk "$(realpath "$DTK")")
fi

status=0

# generate DECOMP_DIR VERSION...
generate() {
  local decomp version_args=() v
  decomp=$(realpath "$1")
  shift
  for v in "$@"; do
    version_args+=(-v "$v")
  done
  # Symbols don't need a build, so write them even if a layout export fails.
  python3 "$decomp/scripts/export_types.py" -o "$root/prime_defs/layouts" "${version_args[@]}" \
    -- "${configure_args[@]}" || status=$?
  python3 "$decomp/scripts/export_data_symbols.py" -o "$root/prime_defs/symbols" \
    --aliases "$root/tools/symbol_aliases.txt" "$@"
}

prime=()
echoes=()
for v in "${versions[@]}"; do
  case "$v" in
    G2M*) echoes+=("$v") ;;
    *) prime+=("$v") ;;
  esac
done
if [ ${#prime[@]} -gt 0 ]; then
  generate "${DECOMP:-$root/../prime-decomp}" "${prime[@]}"
fi
if [ ${#echoes[@]} -gt 0 ]; then
  generate "${ECHOES_DECOMP:-$root/../echoes-decomp}" "${echoes[@]}"
fi
exit $status
