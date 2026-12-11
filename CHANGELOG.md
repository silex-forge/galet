# Changelog

> L'historique de ce code avant la version 0.1.0 (chargeur, menu de
> démarrage, application de test, banc QEMU) est celui de Basalte, dont
> Galet a été extrait : voir le `CHANGELOG.md` de Basalte, jusqu'à sa
> version 0.5.14. Les commits antérieurs sont conservés dans ce dépôt pour
> les chemins `boot/`, `lib/bootmenu/`, `test/testos/` et `xtask/`.

## 0.3.0 — 2026-12-11 · « Le logo de Silex en regard de son entrée »

- **Une icône par entrée du menu graphique** : le logo de Silex devant Silex, l'icône « autre système » (`computer` d'IconPark) devant chaque chaînage (`BootMenu::with_icons` de `jaspe-boot`, `galet_gfx::entry_icon`). Le logo est **le fichier SVG de Silex**, celui de Jaspe (`design/logo/silex.svg`, troisième version : pierre grise à contour épais, sans éclat orange), pré-rendu à 24 px à la compilation de `jaspe-boot` : aucune copie retouchée, aucun SVG lu ni analysé par le chargeur. L'icône suit le genre de l'entrée (Silex ou chaînage), jamais une donnée lue : seules ces deux icônes embarquées existent, dans une table fixe sans allocation.
- **Les flèches bouclent** dans le menu graphique (`BootMenu::set_wrap(true)`, option livrée par Jaspe 0.37.0) : haut sur la première ligne va à la dernière, bas sur la dernière à la première, comme le menu texte ; scénario `gfx-keys` refait en conséquence.
- **Jaspe 0.40.0** (`cd04900`, révision épinglée) : palette B, schéma par défaut Galet (accent bleu-vert) à la place d'Étincelle ; nouvelles dépendances de construction de `jaspe-boot` (`jaspe-iconpark`, `jaspe-svg-subset`), hôte seulement. Des manques listés en 0.2.0 pour `jaspe-boot`, seul le bouclage est livré ; les autres restent ouverts (côté de 2 048, recopie sans second tampon pour `Blt`, titre et aide fixes, ligne de message, sélection directe, allocations sans `try_`, cache de glyphes fixe).
- **Poids** : 222 208 octets (212 992 en 0.2.0, +9 216), dont 4 608 octets de poids des deux icônes (logo 2 880, autre système 1 728) ; plafond de 320 Kio toujours vérifié (marge 105 472). Interface : pic de 22 016 octets (20 992 avant). Premier rendu sous QEMU avec KVM, scénarios lancés un à un : 12 à 26 ms après l'entrée (profil de plateforme `performance`, gouverneur `powersave`).
- **Licences** : `LICENSE-ICONPARK` et `NOTICE-ICONPARK` recopiés de Jaspe à la révision épinglée (Apache-2.0, test d'identité dans `xtask`) ; `NOTICE` décrit les deux icônes et leur origine.
- **Aucun C** : nouvelle commande `cargo xtask no-c` et étape `no-c` de `check` et de la CI : `cargo tree` de tout l'espace de travail (dépendances normales, de construction et de développement), pour l'hôte et pour `x86_64-unknown-uefi`, refuse toute crate `-sys`, `cc`, `cmake`, `bindgen` ou `pkg-config`, et un arbre incomplet (aujourd'hui 39 crates, aucune).
- **La porte échoue si une étape ne produit pas ses résultats** (`check::Expect`) : ligne `Finished` de clippy, un `test result: ok.` par exécutable de test (tests de l'hôte, Miri), lignes de taille et de `no-c`, autant de scénarios réussis qu'annoncés. La sortie des étapes affichées au fil de l'eau est désormais aussi gardée (bornée à 64 Mio ; au-delà, échec). La CI lance chaque étape par la nouvelle commande `cargo xtask step <étape>`, avec les mêmes résultats attendus.
- **Correctif : captures périmées.** Essai à l'appui : avec `target/screens/gfx-default` et ses captures en lecture seule, le scénario passait en relisant les captures de l'exécution précédente (QEMU ne pouvait plus écrire). Le dossier est maintenant vidé sans échec silencieux avant chaque scénario (`build::fresh_dir`), et le même essai fait échouer le scénario et l'étape `qemu-test`. Chaque capture est relue comme fichier ordinaire de taille bornée (`build::read_regular_bounded` : ni lien, ni périphérique).
- Les fichiers de travail des tests de `xtask` vont dans `target/essais/`, plus sous `/tmp`. Usage de `xtask` corrigé (l'option `check --changed`, qui n'existe pas, n'y figure plus).
- Images de référence (empreintes de `galet-gfx`) et captures de `docs/captures/` refaites et relues ; README et manuel à jour.

## 0.2.0 — 2026-12-11 · « Le menu de Galet sur Jaspe »

- **Menu graphique par défaut**, dessiné par la boîte à outils de Jaspe (`jaspe-boot` 0.35.0 : mise en page, cœur d'interface, liste et étiquettes, texte par l'atlas pré-rendu, aucun moteur de polices) dans le mode d'écran courant du micrologiciel (jamais changé) : thème sombre de la charte, ou clair avec la nouvelle fonctionnalité de construction `theme-light` (rien n'est lu au démarrage). Flèches (sans boucler, comportement de la liste de Jaspe gardé tel quel), Début, Fin, Entrée ; Échap passe au menu texte ; compte à rebours de 3 s, seule sa ligne redessinée chaque seconde. Entrées inchangées (Silex puis jusqu'à huit autres systèmes, chaînage, retour au menu sur la même ligne).
- Nouvelle crate `galet-gfx` (`no_std` + `alloc`, sans `unsafe`) : choix de la sortie (`choose_output` : pixels RGB ou BGR écrits dans le tampon d'image ; `Blt` depuis un tampon de Galet pour `PixelBltOnly` ou un tampon d'image annoncé plus petit que son mode ; texte, avec la raison, sans GOP, en `PixelBitMask`, en dessous de 640 × 400 ou au-delà de 2 048 de côté), taille de l'arène (`arena_bytes`), `GfxMenu` (ticks de 100 ms ramenés aux secondes de Jaspe), libellé de Silex borné et imprimable, empreintes des images.
- Nouvelle crate `galet-heap` (`no_std`, sans `unsafe`, sous Miri) : allocateur à table de bits (unités de 64 octets, alignement jusqu'à une page, libération vérifiée, occupation et pic). Le chargeur en fait son allocateur global sur une arène prise d'un bloc par `AllocatePages` avant le menu (tampon arrière + tampon du `Blt` s'il en faut un + 1 Mio) et rendue avant tout lancement ; hors du menu, toute allocation est refusée. Mesuré : l'interface culmine à 20 992 octets (neuf entrées), stable sur 400 changements de choix (`tests/memoire.rs`) ; sous QEMU en 1 280 × 800, pic de 4 107 648 octets sur 5 140 480, arène rendue entière.
- **Repli en texte** : l'ancien menu, inchangé, quand le menu graphique n'est pas possible (raisons ci-dessus, arène refusée, erreur de Jaspe, `Blt` refusé) ou sur Échap ; Galet y reste ensuite. La console est effacée quand le menu graphique avait occupé l'écran.
- Sécurité : aucune entrée de plus que le menu texte ; libellés déjà bornés à 64 octets et réduits à l'ASCII imprimable, tous dans l'atlas ; aucune donnée du disque ne dimensionne une allocation ; tampon d'image incohérent jamais écrit ; erreurs de Jaspe rendues, jamais de panique attendue. `galet-bootmenu` : `Event` et `TickSource` génériques sur la touche (`RawKey`, touche UEFI brute pour le menu graphique).
- Trace des constructions de test (`gfx: …` sur le port série par `EFI_SERIAL_IO_PROTOCOL`, jamais sur la console qui dessinerait par-dessus le menu) : mode, sortie, arène, chaque image rendue, touches, temps jusqu'à la première image, pic de l'arène rendue. Le chargeur de version n'en contient rien. Nouvelle fonctionnalité de test `selftest-gfx-blt` (chemin `Blt` éprouvé sous QEMU).
- Banc : six nouveaux scénarios (`gfx-default`, `gfx-light`, `gfx-blt`, `gfx-keys`, `gfx-escape`, `menu-text-fallback`), 27 en tout plus le lent ; captures d'écran par le moniteur de QEMU (`stop`, `screendump`, `cont`), comparées au pixel près au menu rendu sur l'hôte par `galet-gfx` (nouveau module `xtask/src/screen.rs`) ; `gfx-default` démarre le vrai noyau de Basalte après le menu. Les 21 scénarios du menu texte tournent sans carte graphique (`-vga none`) : sans GOP, leur menu reste lu sur la série. Empreintes des images de référence en 1 280 × 800 figées (`the_reference_images_are_unchanged`). Miri sur `galet-gfx` et `galet-heap` (étapes `miri-gfx`, `miri-heap` de `check` et de la CI).
- Mesures (QEMU 11 avec KVM, OVMF, 1 280 × 800, profil de plateforme « performance ») : `galet.efi` de version **212 992 octets** (plafond 327 680, marge 114 688) ; premier rendu 19 ms après l'entrée du chargeur, scénario seul, dont 12 ms de rendu plein écran (de 16 à 62 ms, rendu de 9 à 54 ms, sous la charge du banc complet, huit scénarios à la fois sur quatre cœurs).
- Documentation : README (captures réelles des deux thèmes, menu, sécurité, limites connues), nouveau manuel `docs/manuel.md` (utilisateur, administrateur, développeur), `docs/captures/`.

## 0.1.5 — 2026-12-11 · « Jaspe épinglé, plafond de 320 Kio »

- Nouvelle dépendance : les crates `jaspe-atlas`, `jaspe-boot` (`default-features = false, features = ["atlas"]`), `jaspe-geom`, `jaspe-theme` et `jaspe-ui` (`default-features = false`) du dépôt de Jaspe, épinglées par dépendance git à la révision exacte de Jaspe 0.35.0 (`fb253270f89962f2855468e36376e65dd0677cdb`), écrite aussi dans le nouveau fichier `jaspe.rev`. Aucune crate tierce de plus dans le verrou (seulement des crates `jaspe-*`). Le chargeur ne s'en sert pas encore : son code ne change pas.
- Contrôles de cohérence (`xtask`) : toutes les `jaspe-*` nomment une seule révision, celle de `jaspe.rev`, et le verrou la suit ; `jaspe-boot` prend la source `atlas` et jamais le moteur de polices ; le lecteur des révisions épinglées est commun à Basalte et Jaspe.
- Licences : la police de l'atlas (Atkinson Hyperlegible Next, SIL OFL 1.1) sera embarquée sous forme de glyphes pré-rendus ; sa licence est recopiée dans `OFL-AtkinsonHyperlegibleNext.txt` (un test vérifie qu'elle est identique à celle de Jaspe à la révision épinglée) et `NOTICE` le dit.
- Taille plafonnée : nouvelle commande `cargo xtask size` (étape `size-boot` de `check` et de la CI) qui compile le chargeur de version et échoue au-delà de 320 Kio (327 680 octets) ; `dist` vérifie le même plafond et compile hors ligne (`cargo fetch --locked`, puis `CARGO_NET_OFFLINE`).
- Profil de version : `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true` (en plus de `panic = "abort"`), comme le profil mesuré par Jaspe : `galet.efi` passe de 86 016 à 46 080 octets.
- README : dépendance envers Jaspe, mise à jour de sa révision, commande `size`.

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
