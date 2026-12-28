#!/usr/bin/env bash
# Met la version de la release dans Cargo.toml et Cargo.lock : scripts/stamp-version.sh 1.2.3
set -euo pipefail
cd "$(dirname "$0")/.."
V=${1:-${GITHUB_REF_NAME#v}}
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "version invalide : $V" >&2; exit 1; }
perl -pi -e 's/^version = "[^"]*"/version = "'"$V"'"/ if $. < 15' Cargo.toml
perl -0pi -e 's/(name = "strata-gate"\nversion = ")[^"]+/${1}'"$V"'/' Cargo.lock
echo "version : $V"
