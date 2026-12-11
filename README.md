# Galet

**État : 0.1.5 — le chargeur de démarrage, projet à part, suit Basalte 0.6.0.**

Galet est le chargeur de démarrage de [Silex](https://github.com/silex-forge/silex),
une application UEFI x86_64 écrite en Rust qui remplace GRUB : elle
propose les autres systèmes que le micrologiciel connaît (menu de
démarrage, compte à rebours, chaînage vers leur chargeur), puis charge
[Basalte](https://github.com/silex-forge/basalte), le noyau de Silex, construit
ses tables de pages, relève la carte mémoire, quitte les services de
démarrage et lui passe la main.

Ce que voit l'utilisateur garde le nom du système : le menu s'intitule
`Silex boot menu`, le noyau est lu dans le répertoire `\silex\` de la
partition EFI (`\silex\kernel.elf`, `\silex\boot.img`) ; le chargeur est
installé en `\EFI\BOOT\BOOTX64.EFI`.

Galet vient du dépôt de Basalte, dont il a été extrait avec son historique
(version 0.5.15 de Basalte) ; l'historique antérieur est décrit dans le
`CHANGELOG.md` de Basalte.

## Contenu

| Chemin | Crate | Rôle |
|---|---|---|
| `boot/` | `galet` | le chargeur UEFI (`BOOTX64.EFI`) |
| `lib/bootmenu/` | `galet-bootmenu` | logique pure du menu (entrées `Boot####`, machine à états, texte), `no_std`, testée sur l'hôte et sous Miri |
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
`atlas` (jamais le moteur de polices). Aujourd'hui Jaspe 0.35.0
(`fb25327`).

La police d'où vient l'atlas (Atkinson Hyperlegible Next) est sous SIL
OFL 1.1 : sa licence est recopiée dans `OFL-AtkinsonHyperlegibleNext.txt`
(identique à celle de Jaspe à la révision épinglée, vérifié par un test)
et décrite dans `NOTICE`. Aucune police n'est lue à l'exécution.

### Mettre à jour la révision de Jaspe

1. Pousser le commit voulu de Jaspe (`main` de `silex-forge/jaspe`).
2. Écrire la révision dans `jaspe.rev` et dans les lignes `jaspe-*` du
   `Cargo.toml`.
3. `cargo update -p jaspe-boot` (et les autres `jaspe-*`), puis
   `cargo xtask check` (taille comprise).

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
| `cargo xtask check` | `fmt`, `clippy-host`, `test-host`, `miri-bootmenu` (à côté), `clippy-boot`, `clippy-testos`, `size-boot`, `qemu-test` ; exigée avant chaque commit |
| `cargo xtask test [--jobs <n>] [--slow\|--list\|<scénario>…]` | scénarios QEMU |
| `cargo xtask build` / `run` | ESP de démonstration (`menu-default`) dans `target/run/esp`, et sa fenêtre QEMU |
| `cargo xtask size` | compile le chargeur de version et affiche sa taille ; échoue au-delà du plafond de **320 Kio** (327 680 octets) |
| `cargo xtask dist` | `target/dist/galet-<version>/BOOTX64.EFI`, compilé sans fonctionnalité de test, sans chemin local, sous le plafond de taille, sur un arbre de travail propre, hors ligne (`cargo fetch --locked` puis compilation sans réseau) |
| `cargo xtask bump <X.Y.Z>` | version dans `Cargo.toml`, `Cargo.lock` et ce README |

`cargo xtask test` lance 21 scénarios QEMU (22 scénarios en tout, dont
1 scénario lent, `watchdog`, lancé par `--slow` ou par son nom), avec
17 variantes compilées du chargeur et de testos : menu et compte à rebours,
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

`.github/workflows/ci.yml` lance les étapes de `check`, mot pour mot, plus
le scénario lent et `dist`, à chaque poussée sur `main`. Depuis 0.1.2, les
dépôts `silex-forge/galet` et `silex-forge/basalte` sont publics et Galet
lit Basalte par HTTPS : aucune clé de déploiement ni aucun secret. Jusqu'à
0.1.1, Basalte était privé et lu par SSH : la CI échouait faute de clé.
Depuis 0.1.4, le travail des scénarios n'installe QEMU et OVMF que depuis
les dépôts d'Ubuntu : les sources apt tierces de l'image hébergée sont
retirées avant `apt-get update` (l'une d'elles avait répondu 403).

## Licence

MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`).
