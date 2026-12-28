# Strata Gate

Relais de DMZ pour Strata Core. Voir README.md.

- Gate ne décide de rien : un nouveau réglage se fait dans le Core (page Gate), jamais ici.
- `link/` est copié tel quel dans Strata-Core `crates/strata-gate-link` : le changer aux deux endroits,
  et garder la compatibilité avec un Gate ou un Core d'une version précédente (`VERSION`).
- Commentaires en français, comme le reste de Strata. `cargo fmt`, `cargo clippy -D warnings`, tests.
- Release : workflow « Release » avec la version. Le binaire est statique (musl).
