# Changelog

> L'historique de ce code avant la version 0.1.0 (chargeur, menu de
> démarrage, application de test, banc QEMU) est celui de Basalte, dont
> Galet a été extrait : voir le `CHANGELOG.md` de Basalte, jusqu'à sa
> version 0.5.14. Les commits antérieurs sont conservés dans ce dépôt pour
> les chemins `boot/`, `lib/bootmenu/`, `test/testos/` et `xtask/`.

## 0.1.4 — 2026-12-11 · « CI : seules les sources apt d'Ubuntu »

- Workflow : avant `apt-get update`, le travail `qemu` retire toutes les sources apt de l'image hébergée sauf `ubuntu.sources` (un `apt-get update` a échoué en 403 sur `packages.microsoft.com`, source tierce dont Galet ne prend rien) ; QEMU et OVMF viennent des seuls dépôts d'Ubuntu.
- README : section « Intégration continue ».

## 0.1.3 — 2026-12-11 · « Basalte 0.6.0 épinglé »

- Les cinq dépendances `basalte-*` passent de Basalte 0.5.16 (`f99f31e`) à Basalte 0.6.0 (`d09f6c3de9d2a90590329e1a1b69431196e86860`), fin du jalon 1.6 (messages), poussée et verte en intégration continue ; `Cargo.lock` mis à jour.
- Aucun changement du chargeur : `basalte-arch`, `basalte-boot-info`, `basalte-elf`, `basalte-paging` et `basalte-tsc` sont identiques entre les deux révisions (`git diff f99f31e d09f6c3de9d2a90590329e1a1b69431196e86860 -- lib/arch lib/boot-info lib/elf lib/paging lib/tsc` vide) ; les scénarios démarrent désormais le vrai noyau 0.6.0.
- README : révision épinglée actuelle.

## 0.1.2 — 2026-12-11 · « Dépôts dans silex-forge, Basalte lu par HTTPS »

- Les dépôts ont été transférés vers l'organisation `silex-forge` : toutes les adresses `yrbane/basalte`, `yrbane/galet`, `yrbane/silex` deviennent `silex-forge/…` (manifeste `repository`, README, NOTICE, workflow, tests de xtask).
- Basalte est public : les cinq dépendances `basalte-*` (toujours épinglées sur Basalte 0.5.16, `f99f31eadde188102794907066ccbd5b52c9e862`) passent de `ssh://git@github.com/…` à `https://github.com/silex-forge/basalte.git`, verrou compris ; le clone de Basalte des scénarios suit la même adresse. La CI n'a plus besoin de clé : elle échouait jusqu'ici faute de pouvoir lire Basalte par SSH.
- Commentaire du workflow et section « Intégration continue » du README réécrits (plus de dépôt privé, ni clé de déploiement, ni secret).

## 0.1.1 — 2026-12-10 · « Basalte 0.5.16 épinglé »

- Les cinq dépendances `basalte-*` passent de Basalte 0.5.14 (`2a26228`) à Basalte 0.5.16 (`f99f31eadde188102794907066ccbd5b52c9e862`), la première révision où le chargeur ne vit plus dans Basalte, poussée et verte en intégration continue ; `Cargo.lock` mis à jour par `cargo update -p basalte-arch -p basalte-boot-info -p basalte-elf -p basalte-paging -p basalte-tsc`. Les scénarios démarrent désormais le noyau 0.5.16 (correctif `SYSRET` sur AMD de 0.5.15 compris), construit par `cargo xtask kernel` depuis le clone `target/basalte/f99f31e…`.
- Aucun changement du chargeur : protocole de démarrage identique entre les deux révisions (le banc de Basalte construisait déjà Galet 0.1.0 avec les crates de son arbre 0.5.16).
- Porte de qualité verte (34,6 s, 21 scénarios), scénario lent `watchdog` vert (334,8 s).
- README : révision épinglée actuelle.

## 0.1.0 — 2026-12-09 · « Galet : le chargeur de démarrage devient un projet à part »

- Le chargeur UEFI de Silex quitte le dépôt du noyau et devient Galet, dépôt à part, avec l'historique de ses chemins (`git filter-repo` sur une copie de Basalte : `boot/`, `lib/bootmenu/`, `test/testos/`, `xtask/`, licences, `rust-toolchain.toml`).
- Crates renommées : `basalte-boot` → `galet` (binaire `galet.efi`, installé en `\EFI\BOOT\BOOTX64.EFI`), `basalte-bootmenu` → `galet-bootmenu`, `basalte-testos` → `galet-testos` (données optionnelles `galet-testos-return` et `galet-testos-disconnect`) ; marque des constructions de test `GALET-TEST-BUILD`. Ce que voit l'utilisateur garde « Silex » : titre du menu, répertoire `\silex\` de la partition EFI.
- Le protocole de démarrage reste défini par le noyau : `basalte-arch`, `basalte-boot-info`, `basalte-elf`, `basalte-paging` et `basalte-tsc` viennent du dépôt de Basalte par dépendance git épinglée (une seule révision, vérifiée par un test de `xtask`).
- Banc propre (`xtask`) : `check` (`fmt`, `clippy-host`, `test-host`, `miri-bootmenu`, `clippy-boot`, `clippy-testos`, `qemu-test`), `test`, `build`, `run`, `dist` (`target/dist/galet-<version>/BOOTX64.EFI`, refusé s'il nomme un chemin local ou porte la marque de test) et `bump`. Les 22 scénarios propres au chargeur sont repris du banc de Basalte (menu, minuteries, chaînage vers testos, refus des images invalides, scénario lent `watchdog`) ; ils démarrent le vrai noyau de Basalte à la révision épinglée, cloné dans `target/basalte/<révision>` et construit par son `cargo xtask kernel`.
- Révision épinglée : Basalte 0.5.14 (`2a26228b6e422a7a4d3ea283bfe18b7a021f29f5`), la première qui offre `cargo xtask kernel <dossier>`, par laquelle le banc construit le vrai noyau des scénarios (clone en cache dans `target/basalte/<révision>/`). Porte de qualité verte, scénario lent `watchdog` compris (335 s).
- Variables du banc renommées `GALET_*` (`GALET_NO_KVM`, `GALET_OVMF_CODE`, `GALET_OVMF_VARS`, `GALET_TEST_TIMEOUT`, `GALET_TEST_JOBS`) ; nouvelle `GALET_BASALTE_SOURCE`.
- `.github/workflows/ci.yml` écrit mais jamais exécuté : sans dépôt distant, et Basalte étant privé, la CI aurait besoin d'une clé de déploiement (non créée) pour lire Basalte.
- README, `NOTICE`, licences MIT et Apache-2.0.
