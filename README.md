# Galet

**État : 0.3.1 — le menu de démarrage est dessiné par Jaspe, la boîte à
outils graphique de Silex, chaque entrée porte son icône (le logo de
Silex en regard de Silex) ; Galet suit Basalte 0.6.0 et Jaspe 0.40.0.**

![Le menu de démarrage de Galet, thème sombre, capturé sous QEMU](docs/captures/menu-sombre.png)

Galet est le chargeur de démarrage de [Silex](https://github.com/silex-forge/silex),
une application UEFI x86_64 écrite en Rust qui remplace GRUB : elle
propose les autres systèmes que le micrologiciel connaît (menu de
démarrage, compte à rebours, chaînage vers leur chargeur), puis charge
[Basalte](https://github.com/silex-forge/basalte), le noyau de Silex, construit
ses tables de pages, relève la carte mémoire, quitte les services de
démarrage et lui passe la main.

**Le menu a l'allure du reste du système** : même charte, mêmes pans,
même police (Atkinson Hyperlegible Next, pré-rendue), mêmes widgets
(liste et étiquettes de [Jaspe](https://github.com/silex-forge/jaspe)),
même palette (schéma Galet, accent bleu-vert), **le logo de Silex** en
regard de son entrée et une icône d'écran devant chaque autre système —
mis en page et rastérisés par le même code que les applications. Tout
cela tient dans un binaire de **222 208 octets** (plafond de 320 Kio
vérifié à chaque commit : 105 472 octets de marge). Le menu apparaît en
**12 à 26 ms** après l'entrée du chargeur sous QEMU avec KVM, scénarios
graphiques lancés un à un (premier rendu plein écran en 1 280 × 800 :
6 à 18 ms), puis seul ce qui change est redessiné.

| Thème sombre (par défaut) | Thème clair (`theme-light`) | Après une flèche (bas) |
|---|---|---|
| ![sombre](docs/captures/menu-sombre.png) | ![clair](docs/captures/menu-clair.png) | ![touche](docs/captures/menu-touche.png) |

Ces images sont des captures réelles de l'écran de QEMU (`screendump`),
comparées **au pixel près** par les scénarios du banc au rendu du même
menu sur l'hôte.

Le logo est **le fichier SVG de Silex**, le même partout : celui de Jaspe
(`design/logo/silex.svg`, à la révision épinglée), pré-rendu à 24 px à la
compilation de `jaspe-boot`, sans retouche ni copie ; le chargeur ne lit
ni n'analyse aucun SVG au démarrage. Le logo et l'icône « autre système »
pèsent 4 608 octets (2 880 + 1 728).

Ce que voit l'utilisateur garde le nom du système : le menu graphique
s'intitule « Silex — démarrage » (le menu texte de secours, `Silex boot
menu`), le noyau est lu dans le répertoire `\silex\` de la partition EFI
(`\silex\kernel.elf`, `\silex\boot.img`) ; le chargeur est installé en
`\EFI\BOOT\BOOTX64.EFI`.

Galet vient du dépôt de Basalte, dont il a été extrait avec son historique
(version 0.5.15 de Basalte) ; l'historique antérieur est décrit dans le
`CHANGELOG.md` de Basalte.

## Le menu

Le menu n'apparaît que si le micrologiciel connaît d'autres systèmes
(sinon Silex démarre aussitôt). Il propose Silex puis jusqu'à huit autres
systèmes ; Silex démarre au bout de 3 s sans touche.

- **Graphique** (par défaut) : flèches haut et bas, qui bouclent (haut
  sur la première ligne va à la dernière, bas sur la dernière à la
  première, comme le menu texte), Début et Fin, Entrée démarre,
  Échap passe au menu texte (console de secours) ; toute touche arrête le
  compte à rebours et affiche l'aide. Dessiné dans le mode d'écran courant
  du micrologiciel (jamais changé : le noyau reçoit le même), de
  640 × 400 à 2 048 × 2 048, pixels RGB ou BGR écrits directement dans le
  tampon d'image, ou posés par `Blt` (mode `PixelBltOnly`, tampon d'image
  annoncé trop petit). Thème sombre de la charte, ou clair si le chargeur
  est construit avec la fonctionnalité `theme-light` : rien n'est lu au
  démarrage pour le choisir. Chaque entrée porte une icône de tête :
  le logo de Silex pour Silex, l'icône « autre système » pour un
  chaînage ; l'icône suit le genre de l'entrée, jamais une donnée lue :
  seules ces deux icônes embarquées existent.
- **Texte** (repli) : l'ancien menu, inchangé (touches `1` à `9`,
  flèches qui bouclent), quand il n'y a pas de GOP, que le mode est en
  `PixelBitMask`, trop petit ou trop grand, que l'arène ne peut être
  prise, que Jaspe rend une erreur ou que `Blt` échoue, ou sur Échap ;
  après un repli, le menu reste en texte.

**Après le choix de Silex : plus aucun silence.** L'écran est effacé et
le chargement s'écrit en clair sur la console du micrologiciel, en mode
graphique comme en texte : `Démarrage de Silex...`, puis l'étape en cours
(`boot: screen: 1280x800 BGR`, `boot: reading \silex\kernel.elf`,
`boot: loading the kernel (<n> bytes)`, `boot: reading \silex\boot.img`,
`boot: mapping memory`, `boot: memory map: <n> entries, <m> RAM ranges
(limit 256)`, `boot: measuring the clock`), et pour finir `boot: leaving
the firmware, starting the kernel` : cette dernière ligne reste à l'écran
après le saut, la suite est écrite par le noyau.

- **Une erreur reste à l'écran** : `boot: error: <raison>` puis `Press
  any key to return to the menu` ; une touche ramène au menu (montré même
  si Silex est seul, sans compte à rebours). Le micrologiciel ne reprend
  plus la main en silence.
- **Une panique du chargeur se dit** : bandeau rouge en haut de l'écran,
  écrit directement dans le tampon d'image avec les glyphes de l'atlas de
  Jaspe (message, fichier et ligne), et ligne `boot: panic: …` sur la
  console tant qu'elle existe ; puis la machine est arrêtée, message à
  l'écran. Le bandeau fonctionne encore après la sortie des services de
  démarrage.
- **`ExitBootServices` est appelé par Galet**, pas par la crate `uefi`
  (qui alloue, panique si l'allocation échoue et redémarre la machine au
  second refus) : tampon de la carte pris d'avance, quatre tentatives
  avec une carte et une clé neuves ; quatre refus s'écrivent en bandeau
  rouge (`Galet : le micrologiciel n'a pas passé la main au noyau`), sans
  panique ni redémarrage.
- **Écran du noyau, dit honnêtement** : le noyau reçoit le tampon d'image
  s'il peut y écrire (RGB ou BGR sur 8 bits, y compris un mode
  `PixelBitMask` aux masques de l'un des deux, tampon qui contient tout
  le mode) ; sinon il reçoit un tampon vide et le chargeur l'annonce
  avant le saut : `boot: warning: no screen for the kernel: <raison>`
  (`PixelBltOnly`, masques inconnus, tampon trop petit) ou `boot: no
  screen for the kernel: no graphics output`.
- **Carte mémoire** : les plages de mémoire vive contiguës, de quelque
  type qu'elles soient, n'en font qu'une ; seuls les trous (régions
  réservées, services d'exécution, MMIO) en séparent deux. Mesuré : 125
  entrées et 6 plages sous OVMF ; des cartes de 150 à 400 descripteurs
  percées de 10 à 60 trous restent sous 64 plages (`xtask/src/memmap.rs`).
  La limite de 256 demande plus de 253 trous ; le compte est affiché à
  chaque démarrage, donc lisible avant le refus `cannot map kernel: too
  many memory ranges`.

**Sécurité.** Le menu graphique ne lit rien de plus que le menu texte :
les libellés viennent des variables `Boot####`, déjà bornés (64 octets)
et réduits à l'ASCII imprimable (tout autre caractère devient `?`), tous
présents dans l'atlas ; police, glyphes et palette sont compilés dans le
binaire, aucune police n'est analysée. La mémoire de l'interface vient
d'une **arène prise d'avance** (tampon arrière + 1 Mio, `AllocatePages`)
et rendue avant de lancer un système ; aucune donnée du disque ne
dimensionne une allocation. Un tampon d'image incohérent avec son mode
n'est jamais écrit (`Blt` le remplace) ; Jaspe ne panique pas et rend ses
erreurs, Galet se replie alors en texte.

## Contenu

| Chemin | Crate | Rôle |
|---|---|---|
| `boot/` | `galet` | le chargeur UEFI (`BOOTX64.EFI`) |
| `lib/bootmenu/` | `galet-bootmenu` | logique pure du menu (entrées `Boot####`, machine à états, texte), `no_std`, testée sur l'hôte et sous Miri |
| `lib/gfx/` | `galet-gfx` | menu graphique sur `jaspe-boot` : choix de la sortie (tampon d'image, `Blt`, texte), taille de l'arène, thème, touches et compte à rebours ; `no_std` + `alloc`, sans `unsafe`, testé sur l'hôte (images de référence, mémoire) |
| `lib/heap/` | `galet-heap` | allocateur de l'arène du menu (table de bits, libère et reprend), `no_std`, sans `unsafe`, testé sous Miri |
| `docs/` | — | manuel (`docs/manuel.md`) et captures du menu |
| `test/testos/` | `galet-testos` | petite application UEFI qui joue « l'autre système » dans les scénarios du menu |
| `xtask/` | `xtask` | banc de test : lints, tests, Miri, scénarios QEMU, `dist` |

## Dépendance envers Basalte

Le **protocole de démarrage est défini par le noyau** : adresses et
chemins (`basalte-boot-info`), structures (`basalte-arch`), lecture des
ELF (`basalte-elf`), tables de pages (`basalte-paging`), horloge
(`basalte-tsc`). Galet prend ces crates dans le dépôt de Basalte, à une
**révision épinglée**, dans les `[workspace.dependencies]` du
`Cargo.toml` racine :

```toml
basalte-arch = { git = "https://github.com/silex-forge/basalte.git", rev = "<sha>" }
```

Les cinq dépendances nomment la même révision (un test de `xtask` le
vérifie) ; aujourd'hui Basalte 0.6.0 (`d09f6c3`), fin du jalon 1.6 (messages) ;
les cinq crates lues par Galet n'ont pas changé depuis Basalte 0.5.16. Ses scénarios démarrent le **vrai noyau** de Basalte à cette
même révision : `xtask` clone Basalte une fois dans
`target/basalte/<révision>` (depuis `GALET_BASALTE_SOURCE` si elle est
posée, sinon le dépôt frère `../basalte` s'il existe, sinon l'URL du
`Cargo.toml`) et y lance `cargo xtask kernel <dossier>`, qui écrit
`kernel.elf` et `boot.img` tels que Basalte les démarre lui-même.

### Mettre à jour la révision de Basalte

1. Pousser le commit voulu de Basalte (`main` de `silex-forge/basalte`).
2. Remplacer la révision dans les cinq lignes `basalte-*` du `Cargo.toml`.
3. `cargo update -p basalte-arch -p basalte-boot-info -p basalte-elf
   -p basalte-paging -p basalte-tsc` (met `Cargo.lock` à jour), puis
   `cargo xtask check`.

### Développer les deux à la fois

Pour essayer Galet contre l'arbre de travail de Basalte sans rien pousser,
sans modifier de fichier suivi : passer à cargo un `[patch]` vers le dépôt
frère, par exemple

```sh
cargo build -p galet --target x86_64-unknown-uefi \
  --config 'patch."https://github.com/silex-forge/basalte.git".basalte-arch.path="../basalte/lib/arch"' \
  …  # une option --config par crate basalte-*
```

(sans `--locked` : le verrou change). Le sens inverse est automatique :
le banc de Basalte construit Galet à la révision qu'il épingle avec ses
propres crates à la place des dépendances git, si bien que Basalte teste
toujours le protocole de son arbre courant.

### Basalte dépend de Galet

Basalte n'a plus de chargeur : son banc (`cargo xtask check`, `test`,
`dist`) construit Galet à la révision écrite dans son fichier `galet.rev`
(source : le dépôt frère `../galet`, sinon l'URL git de Galet), avec les
fonctionnalités d'autotest dont ses scénarios ont besoin.

## Dépendance envers Jaspe

Le menu graphique est dessiné par [Jaspe](https://github.com/silex-forge/jaspe),
la boîte à outils graphique de Silex, par son **profil de démarrage**
(`jaspe-boot` : mise en page, cœur d'interface, liste et étiquettes,
texte par un atlas de glyphes pré-rendus, sans moteur de polices). Les
crates `jaspe-*` sont épinglées comme celles de Basalte, par dépendance
git à une **révision exacte**, la même pour toutes, écrite aussi dans
`jaspe.rev` ; des tests de `xtask` vérifient l'accord du fichier, du
`Cargo.toml` et du `Cargo.lock`, et que le chargeur prend la source
`atlas` (jamais le moteur de polices). Aujourd'hui Jaspe 0.40.0
(`cd04900`).

La police d'où vient l'atlas (Atkinson Hyperlegible Next) est sous SIL
OFL 1.1 : sa licence est recopiée dans `OFL-AtkinsonHyperlegibleNext.txt`
(identique à celle de Jaspe à la révision épinglée, vérifié par un test)
et décrite dans `NOTICE`. Aucune police n'est lue à l'exécution.
L'icône « autre système » vient d'IconPark (Apache-2.0) : sa licence et
son avis sont recopiés dans `LICENSE-ICONPARK` et `NOTICE-ICONPARK`
(identiques à ceux de Jaspe, vérifié par un test).

**Aucun C.** `cargo xtask no-c` (étape `no-c` de `check` et de la CI)
parcourt l'arbre des dépendances de tout l'espace de travail —
normales, de construction et de développement — pour l'hôte et pour la
cible UEFI, et échoue sur toute crate `-sys`, `cc`, `cmake`, `bindgen`
ou `pkg-config` (aujourd'hui : 39 crates, aucune).

### Mettre à jour la révision de Jaspe

1. Pousser le commit voulu de Jaspe (`main` de `silex-forge/jaspe`).
2. Écrire la révision dans `jaspe.rev` et dans les lignes `jaspe-*` du
   `Cargo.toml`.
3. `cargo update -p jaspe-boot` (et les autres `jaspe-*`), puis
   `cargo xtask check` (taille comprise).
4. Si les tests de licence échouent, recopier depuis Jaspe à la même
   révision `assets/fonts/OFL-AtkinsonHyperlegibleNext.txt` et
   `assets/icons/iconpark/LICENSE` et `NOTICE` (en `LICENSE-ICONPARK`,
   `NOTICE-ICONPARK`) ; si l'image du menu change, relire les captures
   et mettre à jour les empreintes (voir le manuel).

Pour essayer l'arbre de travail de Jaspe sans rien pousser, même
méthode que pour Basalte : `--config
'patch."https://github.com/silex-forge/jaspe.git".jaspe-boot.path="../jaspe/crates/jaspe-boot"'`
(une option par crate `jaspe-*`, sans `--locked`).

## Banc de test

Prérequis : la chaîne de `rust-toolchain.toml` (cibles
`x86_64-unknown-uefi` et `x86_64-unknown-none`), le nightly de Miri
(`rustup toolchain install nightly-2026-12-06 --profile minimal
--component miri,rust-src`), `qemu-system-x86_64`, OVMF, et l'accès à GitHub par HTTPS
(Basalte et Jaspe, publics ; une fois, ensuite `dist` compile hors ligne).

| Commande | Effet |
|---|---|
| `cargo xtask check` | `fmt`, `clippy-host`, `test-host`, `miri-bootmenu`, `miri-gfx`, `miri-heap` (à côté), `clippy-boot`, `clippy-testos`, `size-boot`, `qemu-test` ; exigée avant chaque commit |
| `cargo xtask test [--jobs <n>] [--slow\|--list\|<scénario>…]` | scénarios QEMU |
| `cargo xtask build` / `run` | ESP de démonstration (`menu-default`) dans `target/run/esp`, et sa fenêtre QEMU (menu graphique) |
| `cargo xtask step <étape>` | une seule étape de `check`, avec ses résultats attendus (ce que lance la CI) |
| `cargo xtask no-c` | aucune crate de code C dans les dépendances, hôte et cible UEFI |
| `cargo xtask size` | compile le chargeur de version et affiche sa taille ; échoue au-delà du plafond de **320 Kio** (327 680 octets) |
| `cargo xtask dist` | `target/dist/galet-<version>/BOOTX64.EFI`, compilé sans fonctionnalité de test, sans chemin local, sous le plafond de taille, sur un arbre de travail propre, hors ligne (`cargo fetch --locked` puis compilation sans réseau) |
| `cargo xtask bump <X.Y.Z>` | version dans `Cargo.toml`, `Cargo.lock` et ce README |

`cargo xtask test` lance 32 scénarios QEMU (33 scénarios en tout, dont
1 scénario lent, `watchdog`, lancé par `--slow` ou par son nom), avec
24 variantes compilées du chargeur et de testos.

**Menu graphique** (six scénarios, sur la VGA de QEMU) : chaque capture
d'écran (`screendump` du moniteur, machine suspendue le temps de la
prise) est comparée au pixel près au même menu rendu sur l'hôte par
`galet-gfx` à la taille de l'écran capturé — `gfx-default` (menu neuf,
puis une seconde plus tard ; le compte à rebours démarre le **vrai noyau
de Basalte**), `gfx-light` (thème clair), `gfx-blt` (même image posée par
`Blt`), `gfx-keys` (bas, capture, deux fois haut — la seconde boucle
vers la dernière ligne —, deux fois bas — la première boucle vers la
première ligne —, Entrée lance testos), `gfx-escape` (Échap rend le menu texte, même
entrée choisie), `menu-text-fallback` (sans carte graphique : le menu
texte, Silex démarré). Les constructions de test écrivent sur le port
série, par `EFI_SERIAL_IO_PROTOCOL`, des lignes `gfx: …` (mode, sortie,
chaque image rendue, touches, temps jusqu'à la première image, pic de
l'arène rendue) qui synchronisent les captures ; le chargeur de version
n'en contient rien. `cargo xtask test` affiche le temps et le pic de
chaque scénario graphique. Le dossier des captures est vidé avant chaque
scénario, et un dossier qui ne peut l'être (lecture seule) fait échouer
le scénario : une capture périmée n'est jamais relue comme neuve ; chaque
capture est relue comme fichier ordinaire de taille bornée.

**Résultats attendus.** Chaque étape de `check` doit, en plus de finir
sans erreur, produire ses résultats : la ligne `Finished` de cargo pour
clippy, un `test result: ok.` par exécutable de test (tests de l'hôte,
Miri), les lignes de taille et de `no-c`, autant de scénarios réussis
qu'annoncés ; sinon la porte échoue (sortie gardée, bornée à 64 Mio).

**Menu texte** (les 21 autres, sans carte graphique : `-vga none`, donc
sans GOP, le menu texte est lu sur la série) : menu et compte à rebours,
flèches, touches frappées trop tôt, chaînage vers testos (formes courte,
complète et réduite au fichier, sans options, volume déconnecté), retour
au menu, lancement manqué, `BootOrder` de plus de 128 entrées, entrées de
Silex cachées, plus de huit systèmes, et les refus du chargeur (noyau
invalide, segment dans la moitié basse ou inscriptible et exécutable,
pagination à 5 niveaux, processeur sans NX, table du noyau hors de la
projection physique), chacun avec la mémoire rendue au micrologiciel.

Variables : `GALET_NO_KVM` (`1` : émulation imposée), `GALET_OVMF_CODE` /
`GALET_OVMF_VARS`, `GALET_TEST_TIMEOUT` (secondes, défaut 60),
`GALET_TEST_JOBS`, `GALET_BASALTE_SOURCE` (dépôt d'où cloner Basalte).

## Intégration continue

`.github/workflows/ci.yml` lance chaque étape de `check` par
`cargo xtask step <étape>` (mêmes commandes, mêmes résultats attendus), plus
le scénario lent et `dist`, à chaque poussée sur `main`. Depuis 0.1.2, les
dépôts `silex-forge/galet` et `silex-forge/basalte` sont publics et Galet
lit Basalte par HTTPS : aucune clé de déploiement ni aucun secret. Jusqu'à
0.1.1, Basalte était privé et lu par SSH : la CI échouait faute de clé.
Depuis 0.1.4, le travail des scénarios n'installe QEMU et OVMF que depuis
les dépôts d'Ubuntu : les sources apt tierces de l'image hébergée sont
retirées avant `apt-get update` (l'une d'elles avait répondu 403).

**Après le menu** (cinq scénarios) : `error-screen` (en mode graphique,
l'erreur s'écrit, reste, une touche ramène au menu graphique sans compte
à rebours), `panic-shown` et `panic-late` (panique voulue avant et après
la sortie des services de démarrage : la capture d'écran doit porter le
bandeau rouge et son texte), `exit-refused` (clé faussée à chaque
tentative : quatre refus, bandeau, aucun redémarrage), `exit-retry` (deux
refus puis la sortie acceptée : le noyau démarre). Les six scénarios de
refus du noyau (`corrupt-kernel`, `lowhalf-segment`, `wx-segment`,
`la57`, `no-nx`, `outside-physmap`) attendent l'invite, envoient une
touche et exigent le retour du menu. `gfx-blt` donne le mode pour
`PixelBltOnly` : menu posé par `Blt`, avertissement « no screen for the
kernel », le noyau démarre sans écran.

## Limites connues (0.3.1)

- Rien de ce qui suit le menu n'a été vu sur un vrai PC : étapes, erreur,
  bandeau et refus de sortie ne sont prouvés que sous QEMU (OVMF). Un
  micrologiciel qui arrête ses services au premier refus
  d'`ExitBootServices` ne laisse que le bandeau, pas la ligne de console ;
  sans tampon d'image (`PixelBltOnly`, pas de GOP), il n'y a pas de
  bandeau, seulement la console.
- Les lignes du chargement sont en anglais sur la console du
  micrologiciel (sa police n'a pas forcément d'accents ; `Démarrage de
  Silex...` perd le sien si elle le refuse) ; le bandeau est en français.
- Après une erreur, le chargeur ne rend plus la main au micrologiciel :
  l'option de démarrage suivante n'est plus essayée d'elle-même, il faut
  la choisir dans le menu.

- Écran de plus de 2 048 pixels de côté (2 560 × 1 600, 4K) : menu texte,
  le tampon arrière de `jaspe-boot` étant borné à 2 048 ; Galet ne change
  pas de mode (le noyau reçoit celui du micrologiciel).
- Le menu graphique n'a pas les touches `1` à `9` du menu texte, ni de
  ligne pour les messages (lancement manqué, entrées trop grandes ou en
  trop) : ils passent par la console texte avant que le menu soit
  redessiné en entier.
- Titre et aide du menu graphique en français seulement (ceux de
  `jaspe-boot`) ; le menu texte reste en anglais.
- Thème choisi à la construction seulement. Le menu graphique de 0.3.0 a
  été vu sur un portable réel (affichage et chaînage) ; les captures
  comparées viennent de QEMU (OVMF, VGA standard en BGR).
- Les scénarios graphiques démarrent une construction de test : elle ne
  diffère du chargeur de version que par les lignes `gfx: …` de la trace.

## Licence

MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`) ; les
glyphes pré-rendus de la police Atkinson Hyperlegible Next embarqués dans
le binaire restent sous SIL OFL 1.1 (`OFL-AtkinsonHyperlegibleNext.txt`) ;
l'icône « autre système » d'IconPark reste sous Apache-2.0
(`LICENSE-ICONPARK`, `NOTICE-ICONPARK`).
