# Manuel de Galet (0.2.0)

Galet est le chargeur de démarrage UEFI de Silex. Ce manuel a trois
parties : l'utilisateur (le menu), l'administrateur (installer,
construire, choisir le thème) et le développeur (architecture, banc de
test, mise à jour de Jaspe).

## 1. Utilisateur : le menu de démarrage

Le menu n'apparaît que si le micrologiciel connaît d'autres systèmes que
Silex ; sinon Silex démarre aussitôt. Silex est toujours la première
ligne ; viennent ensuite jusqu'à huit autres systèmes, dans l'ordre de
`BootOrder`. Sans touche, la ligne choisie (Silex) démarre au bout de
3 secondes ; la ligne « Démarrage dans N s » décompte.

### Menu graphique (par défaut)

| Touche | Effet |
|---|---|
| ↑ / ↓ | ligne précédente / suivante ; la liste **ne boucle pas** (en haut, ↑ ne fait rien) |
| Début / Fin | première / dernière ligne |
| Entrée | démarre la ligne choisie |
| Échap | passe au menu texte (console de secours), même ligne choisie |
| toute autre touche | arrête le compte à rebours |

La première touche arrête le compte à rebours et remplace sa ligne par
l'aide du clavier. Si un autre système rend la main (ou n'a pas pu être
lancé), le menu revient, sur la même ligne, sans compte à rebours.

### Menu texte (secours)

Le menu texte d'avant 0.2.0, inchangé : `Silex boot menu`, une ligne
numérotée par système, `>` devant la ligne choisie, touches `1` à `9`
pour démarrer directement, flèches (qui bouclent) et Entrée. Galet le
prend quand le menu graphique n'est pas possible : pas de sortie
graphique (GOP), écran plus petit que 640 × 400 ou plus grand que
2 048 pixels de côté, format de pixels à masques, mémoire refusée par le
micrologiciel, erreur du dessin ; et sur Échap. Une fois en texte, Galet
y reste jusqu'au démarrage.

## 2. Administrateur

- **Installation** : `BOOTX64.EFI` (archive de la version, ou
  `cargo xtask dist`) dans `\EFI\BOOT\` de la partition EFI ; le noyau et
  l'image de démarrage dans `\silex\kernel.elf` et `\silex\boot.img`.
- **Taille** : 212 992 octets en 0.2.0 ; plafond de 327 680 octets
  (320 Kio) vérifié par `cargo xtask size`, `check`, la CI et `dist`.
- **Thème** : sombre par défaut (charte de Jaspe, schéma Étincelle).
  Thème clair : construire avec la fonctionnalité `theme-light`
  (`cargo build --release -p galet --target x86_64-unknown-uefi
  --features theme-light`). Le thème n'est jamais lu au démarrage : un
  réglage en variable NVRAM serait une entrée de plus, à décider.
- **Écran** : Galet garde le mode choisi par le micrologiciel et le
  transmet au noyau ; il ne change jamais de mode.
- **Sécurité** : le menu ne lit que ce que lisait le menu texte
  (variables `BootOrder` et `Boot####`, touches). Les libellés sont
  bornés à 64 octets et réduits à l'ASCII imprimable (`?` sinon), tous
  présents dans l'atlas de glyphes. Aucune police n'est lue ni analysée :
  les glyphes sont pré-rendus à la compilation et vérifiés par le
  compilateur. La mémoire du menu (tampon arrière de la taille de
  l'écran + 1 Mio) est prise d'un bloc avant le menu et rendue avant tout
  lancement ; si le micrologiciel la refuse, menu texte. Un tampon
  d'image plus petit que son mode n'est jamais écrit (`Blt` le
  remplace). Tant que la signature du noyau n'est pas vérifiée, le risque
  *evil maid* reste entier (conception de Silex).

## 3. Développeur

### Architecture

| Crate | Rôle | `unsafe` |
|---|---|---|
| `galet-bootmenu` | entrées `Boot####`, machine à états et texte du menu de secours, attente touche-ou-tick | non |
| `galet-gfx` | menu graphique : `choose_output` (tampon d'image, `Blt` ou texte, avec la raison), `arena_bytes`, `GfxMenu` (sur `jaspe_boot::BootMenu`, ticks de 100 ms ramenés aux secondes de Jaspe), thème, empreinte des images | non |
| `galet-heap` | table de bits de l'arène (unités de 64 octets, alignement jusqu'à une page, libération vérifiée, occupation et pic) | non |
| `galet` (`boot/`) | entrées-sorties UEFI : `heap.rs` (allocateur global sur l'arène), `gfx.rs` (GOP, recopie directe ou `Blt`, boucle du menu), `trace.rs` (lignes `gfx:` des constructions de test), `menu.rs` (choix graphique ou texte, lancements) | oui, documenté bloc par bloc |

Le texte du menu vient de `jaspe-boot` en source `atlas` (jamais
`engine`) : un test de `xtask` le vérifie dans `Cargo.toml`.
`Ui::set_atlas` (icônes) n'est jamais appelé.

### Mémoire

`tests/memoire.rs` de `galet-gfx` consigne chaque allocation du menu
(neuf entrées) sur l'hôte et la rejoue dans `galet-heap` à la taille que
prend Galet : l'interface culmine à 20 992 octets en plus du tampon
arrière, de 640 × 400 à 1 920 × 1 080 ; sur 400 changements de choix,
l'occupation revient au même octet près et le pic ne grandit pas. Sous
QEMU (1 280 × 800), l'arène de 5 140 480 octets culmine à 4 107 648
(8 203 648 avec le tampon du `Blt`) et est rendue entière.

### Banc de test

`cargo xtask check` : formatage, clippy, tests de l'hôte, Miri
(`galet-bootmenu`, `galet-gfx`, `galet-heap`), clippy UEFI, taille, puis
les 27 scénarios QEMU. Les scénarios graphiques capturent l'écran par le
moniteur de QEMU (`stop`, `screendump`, `cont`) quand la trace annonce
l'image voulue, et la comparent au pixel près au menu rendu sur l'hôte à
la même taille (`xtask/src/screen.rs`) ; une capture qui diffère laisse
l'image attendue à côté (`target/screens/<scénario>/<nom>.attendu.ppm`).
Les empreintes des images de référence en 1 280 × 800 sont figées dans
`galet-gfx` (`the_reference_images_are_unchanged`).

### Mettre à jour Jaspe

Voir le README (« Mettre à jour la révision de Jaspe »). Si l'image du
menu change, le test des empreintes échoue : vérifier les nouvelles
captures (`target/screens/`), mettre à jour les empreintes et les images
de `docs/captures/` (converties des captures PPM), et le dire dans le
CHANGELOG.
