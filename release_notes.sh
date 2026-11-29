#!/bin/bash
# Prints the README.md changelog entry for <version>; fails if there isn't one.
# Headings look like "### 1.5.2" or "### 1.5.0/1.5.1".
# usage: release_notes.sh <version>
set -euo pipefail

DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"

NOTES=$(awk -v version="$1" '
  /^## / { in_changelog = ($0 == "## Version History"); if (found) exit; next }
  /^### / {
    if (found) exit
    n = split(substr($0, 5), parts, /[\/ ]/)
    for (i = 1; i <= n; i++) if (in_changelog && parts[i] == version) found = 1
    next
  }
  found { print }
' "${DIR}/README.md")

if [ -z "$(echo "${NOTES}" | tr -d '[:space:]')" ]; then
  echo "No changelog entry for $1 in README.md" >&2
  exit 1
fi
echo "${NOTES}"
