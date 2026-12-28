# Strata Gate

Le relais entre Internet et Strata Core. Il se pose dans la DMZ ; le Core reste sur l'intranet.

- **Le Core ouvre la liaison** (QUIC chiffré, port UDP 7443). De Gate vers le Core : aucun port.
- Gate ne garde rien : ses certificats, l'empreinte des Core reconnus. Tout se règle dans le Core,
  Réglages › Gate.
- Plusieurs Core peuvent passer par le même Gate.

## Installer

Sur un Mac (macOS 12 ou plus, Intel ou Apple), ouvrir
[Strata-Gate.pkg](https://github.com/DamienP2/Strata-Gate/releases/latest/download/Strata-Gate.pkg). Il n'est pas signé
par Apple : macOS le bloque la première fois, il s'autorise dans Réglages Système › Confidentialité et sécurité ›
« Ouvrir quand même ».

Sur Ubuntu ou Debian (x86-64), ou sur un Mac par le Terminal :

```
curl -fsSL https://github.com/DamienP2/Strata-Gate/releases/latest/download/install.sh | sudo bash
```

À la fin, un code s'affiche : le donner au Core. Un autre code : `sudo strata-gate code`.
Le journal : `journalctl -u strata-gate -f` ; sur un Mac,
`sudo tail -f "/Library/Application Support/Strata Gate/gate.log"`.

Sur un Mac, Gate est un service (`fr.strata.gate`) : il démarre avec lui, sans session ouverte, et
l'empêche de se mettre en veille. Pour une vraie DMZ, préférer Linux.

## Ports

| De | Vers | Port | Pour |
|---|---|---|---|
| Internet | Gate | 443 TCP | Pages, Call, Intercom |
| Internet | Gate | 3478 UDP | Son et image de Call |
| Internet | Gate | 9000 – 9049 UDP | SRT et RIST reçus |
| Internet | Gate | 1935 TCP | RTMP reçu |
| Core | Gate | 7443 UDP | La liaison |
| Gate | Internet | 443 TCP, et ce que le Core va chercher | Certificats, sources |

Le nom de domaine et ses sous-domaines (`gate.exemple.fr`, `*.gate.exemple.fr`) pointent vers
l'adresse publique de Gate. Les certificats viennent de Let's Encrypt, par le port 443.

## Le code

- `link/` : le protocole, partagé avec Strata Core (copié dans `crates/strata-gate-link`).
- `gate/` : le programme. `cores.rs` (appairage, liaisons), `web.rs` (port 443, certificats),
  `ports.rs` (ports reçus), `out.rs` (ce que le Core va chercher), `update.rs` (mise à jour donnée
  par le Core).
