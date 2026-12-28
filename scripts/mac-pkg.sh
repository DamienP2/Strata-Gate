#!/bin/bash
# L'installateur Mac, non signé : scripts/mac-pkg.sh <programme> <version> <fichier.pkg>
set -euo pipefail
root="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/scripts"
cp "$1" "$tmp/scripts/strata-gate"
cp "$root/install.sh" "$root/mac/postinstall" "$tmp/scripts/"
chmod 755 "$tmp/scripts/"*
pkgbuild --quiet --nopayload --scripts "$tmp/scripts" --identifier fr.strata.gate --version "$2" "$tmp/gate.pkg"
sed "s/VERSION/$2/" "$root/mac/distribution.xml" > "$tmp/distribution.xml"
productbuild --quiet --distribution "$tmp/distribution.xml" --resources "$root/mac" --package-path "$tmp" "$3"
