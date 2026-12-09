# Changelog

> L'historique de ce code avant la version 0.1.0 (chargeur, menu de
> démarrage, application de test, banc QEMU) est celui de Basalte, dont
> Galet a été extrait : voir le `CHANGELOG.md` de Basalte, jusqu'à sa
> version 0.5.14. Les commits antérieurs sont conservés dans ce dépôt pour
> les chemins `boot/`, `lib/bootmenu/`, `test/testos/` et `xtask/`.

## 0.1.0 — 2026-12-09 · « Galet : le chargeur de démarrage devient un projet à part »

- Le chargeur UEFI de Silex quitte le dépôt du noyau et devient Galet, dépôt à part, avec l'historique de ses chemins (`git filter-repo` sur une copie de Basalte : `boot/`, `lib/bootmenu/`, `test/testos/`, `xtask/`, licences, `rust-toolchain.toml`).
- Crates renommées : `basalte-boot` → `galet` (binaire `galet.efi`, installé en `\EFI\BOOT\BOOTX64.EFI`), `basalte-bootmenu` → `galet-bootmenu`, `basalte-testos` → `galet-testos` (données optionnelles `galet-testos-return` et `galet-testos-disconnect`) ; marque des constructions de test `GALET-TEST-BUILD`. Ce que voit l'utilisateur garde « Silex » : titre du menu, répertoire `\silex\` de la partition EFI.
- Le protocole de démarrage reste défini par le noyau : `basalte-arch`, `basalte-boot-info`, `basalte-elf`, `basalte-paging` et `basalte-tsc` viennent du dépôt de Basalte par dépendance git épinglée (une seule révision, vérifiée par un test de `xtask`).
- Banc propre (`xtask`) : `check` (`fmt`, `clippy-host`, `test-host`, `miri-bootmenu`, `clippy-boot`, `clippy-testos`, `qemu-test`), `test`, `build`, `run`, `dist` (`target/dist/galet-<version>/BOOTX64.EFI`, refusé s'il nomme un chemin local ou porte la marque de test) et `bump`. Les 22 scénarios propres au chargeur sont repris du banc de Basalte (menu, minuteries, chaînage vers testos, refus des images invalides, scénario lent `watchdog`) ; ils démarrent le vrai noyau de Basalte à la révision épinglée, cloné dans `target/basalte/<révision>` et construit par son `cargo xtask kernel`.
- Révision épinglée : Basalte 0.5.14 (`2a26228b6e422a7a4d3ea283bfe18b7a021f29f5`), la première qui offre `cargo xtask kernel <dossier>`, par laquelle le banc construit le vrai noyau des scénarios (clone en cache dans `target/basalte/<révision>/`). Porte de qualité verte, scénario lent `watchdog` compris (335 s).
- Variables du banc renommées `GALET_*` (`GALET_NO_KVM`, `GALET_OVMF_CODE`, `GALET_OVMF_VARS`, `GALET_TEST_TIMEOUT`, `GALET_TEST_JOBS`) ; nouvelle `GALET_BASALTE_SOURCE`.
- `.github/workflows/ci.yml` écrit mais jamais exécuté : sans dépôt distant, et Basalte étant privé, la CI aurait besoin d'une clé de déploiement (non créée) pour lire Basalte.
- README, `NOTICE`, licences MIT et Apache-2.0.
