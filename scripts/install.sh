#!/usr/bin/env bash
# Installe Strata Gate, sous Ubuntu ou Debian (x86-64) ou sur un Mac (macOS 12 ou plus) :
#   curl -fsSL https://github.com/DamienP2/Strata-Gate/releases/latest/download/install.sh | sudo bash
# Sans accès à GitHub, copier install.sh et le programme de la release sur la machine, puis :
#   sudo bash install.sh ./strata-gate-0.1.0-linux-x86_64
# Relancé, il met Gate à jour ; les Core reliés le restent.
set -euo pipefail
REPO="${STRATA_GATE_REPO:-DamienP2/Strata-Gate}"
VERSION="${STRATA_GATE_VERSION:-latest}"
die() { printf '✗ %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "lancez-le avec sudo"
case "$(uname -s)" in
  Linux)
    [ "$(uname -m)" = x86_64 ] || die "Strata Gate s'installe sur un processeur x86-64 (ici : $(uname -m))"
    command -v systemctl >/dev/null || die "systemd est nécessaire"
    SYSTEM=linux-x86_64 DIR=/var/lib/strata-gate ACCOUNT=strata-gate
    ;;
  Darwin)
    SYSTEM=macos-universal DIR="/Library/Application Support/Strata Gate" ACCOUNT=_stratagate
    ;;
  *) die "Strata Gate s'installe sous Linux ou macOS" ;;
esac
as_gate() { if [ "$SYSTEM" = macos-universal ]; then (cd / && sudo -u "$ACCOUNT" "$@"); else (cd / && runuser -u "$ACCOUNT" -- "$@"); fi; }
check() { if command -v sha256sum >/dev/null; then sha256sum -c --quiet -; else shasum -a 256 -c - >/dev/null; fi; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
if [ $# -ge 1 ]; then
  [ -f "$1" ] || die "$1 : fichier introuvable"
  cp "$1" "$tmp/strata-gate"
  # Venu d'un navigateur, macOS refuserait de le lancer.
  [ "$SYSTEM" != macos-universal ] || xattr -c "$tmp/strata-gate"
else
  command -v curl >/dev/null || die "curl est nécessaire : apt-get install curl"
  base="https://github.com/$REPO/releases/latest/download"
  [ "$VERSION" = latest ] || base="https://github.com/$REPO/releases/download/v${VERSION#v}"
  curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" || die "impossible de joindre GitHub ($base)"
  name="$(awk -v s="-$SYSTEM\$" '$2 ~ /^strata-gate-/ && $2 ~ s { print $2; exit }' "$tmp/SHA256SUMS")"
  [ -n "$name" ] || die "pas de programme dans cette release"
  echo "Téléchargement de $name"
  curl -fL --progress-bar "$base/$name" -o "$tmp/$name"
  (cd "$tmp" && grep "  $name\$" SHA256SUMS | check) || die "l'empreinte de $name ne correspond pas"
  mv "$tmp/$name" "$tmp/strata-gate"
fi

# Le compte du service, sans connexion possible.
account_linux() {
  id "$ACCOUNT" >/dev/null 2>&1 || useradd --system --home-dir "$DIR" --shell /usr/sbin/nologin "$ACCOUNT"
}
account_mac() {
  dscl . -read "/Users/$ACCOUNT" >/dev/null 2>&1 && return
  local n=300
  while dscl . -list /Users UniqueID | awk '{ print $2 }' | grep -qx "$n" || dscl . -list /Groups PrimaryGroupID | awk '{ print $2 }' | grep -qx "$n"; do n=$((n + 1)); done
  dscl . -create "/Groups/$ACCOUNT"
  dscl . -create "/Groups/$ACCOUNT" PrimaryGroupID "$n"
  dscl . -create "/Users/$ACCOUNT"
  dscl . -create "/Users/$ACCOUNT" UniqueID "$n"
  dscl . -create "/Users/$ACCOUNT" PrimaryGroupID "$n"
  dscl . -create "/Users/$ACCOUNT" UserShell /usr/bin/false
  dscl . -create "/Users/$ACCOUNT" NFSHomeDirectory /var/empty
  dscl . -create "/Users/$ACCOUNT" RealName "Strata Gate"
  dscl . -create "/Users/$ACCOUNT" IsHidden 1
}

service_linux() {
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
}

# Le service du Mac. caffeinate : tant que Gate tourne, le Mac ne se met pas en veille tout seul.
service_mac() {
  local job=fr.strata.gate firewall=/usr/libexec/ApplicationFirewall/socketfilterfw
  local plist="/Library/LaunchDaemons/$job.plist"
  cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$job</string>
  <key>UserName</key><string>$ACCOUNT</string>
  <key>GroupName</key><string>$ACCOUNT</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/caffeinate</string><string>-is</string>
    <string>$DIR/bin/strata-gate</string><string>run</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>1</integer>
  <key>ProcessType</key><string>Interactive</string>
  <key>SoftResourceLimits</key><dict><key>NumberOfFiles</key><integer>16384</integer></dict>
  <key>HardResourceLimits</key><dict><key>NumberOfFiles</key><integer>16384</integer></dict>
  <key>StandardOutPath</key><string>$DIR/gate.log</string>
  <key>StandardErrorPath</key><string>$DIR/gate.log</string>
</dict>
</plist>
PLIST
  chown root:wheel "$plist"
  chmod 644 "$plist"
  : > "$DIR/gate.log"
  chown "$ACCOUNT:$ACCOUNT" "$DIR/gate.log"
  # Le pare-feu du Mac, s'il est actif, demanderait l'accord de quelqu'un devant l'écran.
  if "$firewall" --getglobalstate | grep -q enabled; then
    "$firewall" --add "$DIR/bin/strata-gate" >/dev/null || true
    "$firewall" --unblockapp "$DIR/bin/strata-gate" >/dev/null || true
  fi
  if launchctl print "system/$job" >/dev/null 2>&1; then
    launchctl bootout "system/$job" || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do launchctl print "system/$job" >/dev/null 2>&1 || break; sleep 1; done
  fi
  launchctl enable "system/$job"
  launchctl bootstrap system "$plist"
  sleep 2
  pgrep -u "$ACCOUNT" -x strata-gate >/dev/null || { tail -n 20 "$DIR/gate.log" >&2; die "Gate ne démarre pas"; }
}

if [ "$SYSTEM" = macos-universal ]; then account_mac; else account_linux; fi
install -d -o "$ACCOUNT" -g "$ACCOUNT" -m 700 "$DIR" "$DIR/bin"
install -o "$ACCOUNT" -g "$ACCOUNT" -m 755 "$tmp/strata-gate" "$DIR/bin/strata-gate.part"
as_gate "$DIR/bin/strata-gate.part" --version || die "le programme ne démarre pas"
mv -f "$DIR/bin/strata-gate.part" "$DIR/bin/strata-gate"

# La commande « strata-gate » : toujours sous le compte du service, jamais en root.
install -d -m 755 /usr/local/bin
if [ "$SYSTEM" = macos-universal ]; then RUN="sudo -u $ACCOUNT"; else RUN="runuser -u $ACCOUNT --"; fi
cat > /usr/local/bin/strata-gate <<CMD
#!/bin/sh
[ "\$(id -u)" -eq 0 ] || { echo "✗ lancez-le avec sudo" >&2; exit 1; }
cd / && exec $RUN "$DIR/bin/strata-gate" "\$@"
CMD
chmod 755 /usr/local/bin/strata-gate

if [ "$SYSTEM" = macos-universal ]; then service_mac; else service_linux; fi

echo
if /usr/local/bin/strata-gate status | grep -q '^relié à'; then
  echo "✓ Strata Gate est à jour."
else
  echo "✓ Strata Gate est installé."
  echo
  echo "  Dans Strata Core, Réglages › Gate › Ajouter un Gate, avec ce code (valable une heure) :"
  echo
  echo "      $(/usr/local/bin/strata-gate code)"
  echo
  echo "  Un autre code : sudo strata-gate code"
fi
if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then
  echo
  echo "  Le pare-feu de ce serveur (ufw) est actif. À ouvrir : 443/tcp, 3478/udp, 9000:9049/udp, 1935/tcp, 7443/udp."
fi
