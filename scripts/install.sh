#!/usr/bin/env bash
# Installe Strata Gate sur le serveur de la DMZ (Ubuntu ou Debian, x86-64) :
#   curl -fsSL https://github.com/DamienP2/Strata-Gate/releases/latest/download/install.sh | sudo bash
# Sans accès à GitHub, copier install.sh et le programme de la release sur le serveur, puis :
#   sudo bash install.sh ./strata-gate-0.1.0-linux-x86_64
# Relancé, il met Gate à jour ; les Core reliés le restent.
set -euo pipefail
REPO="${STRATA_GATE_REPO:-DamienP2/Strata-Gate}"
VERSION="${STRATA_GATE_VERSION:-latest}"
DIR=/var/lib/strata-gate
die() { printf '✗ %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "lancez-le avec sudo"
[ "$(uname -m)" = x86_64 ] || die "Strata Gate s'installe sur un processeur x86-64 (ici : $(uname -m))"
command -v systemctl >/dev/null || die "systemd est nécessaire"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
if [ $# -ge 1 ]; then
  [ -f "$1" ] || die "$1 : fichier introuvable"
  cp "$1" "$tmp/strata-gate"
else
  command -v curl >/dev/null || die "curl est nécessaire : apt-get install curl"
  base="https://github.com/$REPO/releases/latest/download"
  [ "$VERSION" = latest ] || base="https://github.com/$REPO/releases/download/v${VERSION#v}"
  curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" || die "impossible de joindre GitHub ($base)"
  name="$(awk '$2 ~ /^strata-gate-.*-linux-x86_64$/ { print $2; exit }' "$tmp/SHA256SUMS")"
  [ -n "$name" ] || die "pas de programme dans cette release"
  echo "Téléchargement de $name"
  curl -fL --progress-bar "$base/$name" -o "$tmp/$name"
  (cd "$tmp" && grep "  $name\$" SHA256SUMS | sha256sum -c --quiet -) || die "l'empreinte de $name ne correspond pas"
  mv "$tmp/$name" "$tmp/strata-gate"
fi

id strata-gate >/dev/null 2>&1 || useradd --system --home-dir "$DIR" --shell /usr/sbin/nologin strata-gate
install -d -o strata-gate -g strata-gate -m 700 "$DIR" "$DIR/bin"
install -o strata-gate -g strata-gate -m 755 "$tmp/strata-gate" "$DIR/bin/strata-gate.part"
runuser -u strata-gate -- "$DIR/bin/strata-gate.part" --version || die "le programme ne démarre pas"
mv -f "$DIR/bin/strata-gate.part" "$DIR/bin/strata-gate"

# La commande « strata-gate » : toujours sous le compte du service, jamais en root.
cat > /usr/local/bin/strata-gate <<'CMD'
#!/bin/sh
[ "$(id -u)" -eq 0 ] || { echo "✗ lancez-le avec sudo" >&2; exit 1; }
cd / && exec runuser -u strata-gate -- /var/lib/strata-gate/bin/strata-gate "$@"
CMD
chmod 755 /usr/local/bin/strata-gate

# Le son et l'image arrivent par rafales : de la place pour les recevoir.
cat > /etc/sysctl.d/60-strata-gate.conf <<'CONF'
net.core.rmem_max = 16777216
net.core.wmem_max = 16777216
CONF
sysctl -q -p /etc/sysctl.d/60-strata-gate.conf || true

cat > /etc/systemd/system/strata-gate.service <<'UNIT'
[Unit]
Description=Strata Gate
Wants=network-online.target
After=network-online.target

[Service]
User=strata-gate
Group=strata-gate
ExecStart=/var/lib/strata-gate/bin/strata-gate run
Restart=always
RestartSec=1
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/var/lib/strata-gate
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable -q strata-gate
systemctl restart strata-gate
sleep 1
systemctl is-active -q strata-gate || die "Gate ne démarre pas : journalctl -u strata-gate -n 30"

echo
if strata-gate status | grep -q '^relié à'; then
  echo "✓ Strata Gate est à jour."
else
  echo "✓ Strata Gate est installé."
  echo
  echo "  Dans Strata Core, Réglages › Gate › Ajouter un Gate, avec ce code (valable une heure) :"
  echo
  echo "      $(strata-gate code)"
  echo
  echo "  Un autre code : sudo strata-gate code"
fi
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  echo
  echo "  Le pare-feu de ce serveur (ufw) est actif. À ouvrir : 443/tcp, 3478/udp, 9000:9049/udp, 1935/tcp, 7443/udp."
fi
