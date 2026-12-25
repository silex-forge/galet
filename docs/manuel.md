# Manuel de Galet (0.11.2)

Galet est le chargeur de démarrage UEFI de Silex. Ce manuel a trois
parties : l'utilisateur (le menu), l'administrateur (installer,
construire, choisir le thème) et le développeur (architecture, banc de
test, mise à jour de Jaspe).

## 1. Utilisateur : le menu de démarrage

Le menu est toujours montré. Silex est la première ligne ; viennent
ensuite jusqu'à sept autres systèmes, dans l'ordre de `BootOrder`, puis
la dernière ligne, **« Silex — diagnostic »**. Sans touche, la ligne
choisie (Silex) démarre au bout de 3 secondes ; la ligne « Démarrage dans
N s » décompte. Chaque ligne du menu graphique porte une icône : le logo
de Silex devant Silex et devant son diagnostic, une icône d'écran devant
chaque autre système.

**Quand choisir « Silex — diagnostic » ?** Quand Silex ne démarre pas
comme attendu et que la machine n'a pas de port série. Le noyau démarre
normalement, puis redémarre la machine tout seul (dix secondes après
s'être mis au repos, ou tout de suite s'il s'arrête sur une erreur). Au
redémarrage, Galet écrit ce que le noyau avait dit dans le fichier
`\silex\dmesg.log` de la clé ou du disque de démarrage (le précédent
est gardé dans `\silex\dmesg.old`) : ce fichier se lit depuis n'importe
quel système. Si la mémoire de la machine ne survit pas au redémarrage,
le fichier n'est pas écrit ; rien d'autre n'est perdu. Galet relit le
fichier qu'il vient d'écrire : s'il ne retrouve pas exactement le journal
vérifié, il le supprime et l'écrit à l'écran (`dmesg: warning: … NOT
written … read back differs, file removed`) — un `dmesg.log` présent est
un journal exact.

### Menu graphique (par défaut)

| Touche | Effet |
|---|---|
| ↑ / ↓ | ligne précédente / suivante ; la liste **boucle** (↑ sur la première ligne va à la dernière, ↓ sur la dernière à la première) |
| Début / Fin | première / dernière ligne |
| Entrée | démarre la ligne choisie |
| ← / → | **autre mode d'écran** : le mode précédent / suivant parmi ceux que le micrologiciel offre ; l'écran change aussitôt et la ligne de l'écran, sous le menu, dit lequel (« Écran : 1920 × 1200 — choisi à la main (3 sur 7) ») ; Entrée démarre avec |
| Échap | **mode sûr** : remet le mode d'écran du micrologiciel et passe au menu texte (console de secours), même ligne choisie |
| toute autre touche | arrête le compte à rebours |

Autour du menu, Galet écrit en haut son nom (« Galet · Amorceur ») et
sa version, en bas le mode d'écran et sa raison (« Écran : 2560 × 1600 —
mode natif de la dalle », « plus grand mode offert par le
micrologiciel », « mode du micrologiciel, gardé : rien de plus grand
n'est offert », « mode du micrologiciel : il n'annonce pas de tampon
assez grand pour les autres », « mode du micrologiciel : sans retour
possible, rien n'est essayé »…), puis l'aide des touches, visible dès le compte à
rebours. La version est celle à donner dans un rapport.

La première touche arrête le compte à rebours et remplace sa ligne par
l'aide du clavier. Si un autre système rend la main (ou n'a pas pu être
lancé), le menu revient, sur la même ligne, sans compte à rebours.

### Mode d'écran, et mode sûr

Avant le menu graphique, Galet choisit le mode d'écran : la résolution
native de la dalle (lue dans son EDID), sinon le plus grand mode que le
micrologiciel offre, sans dépasser 3 840 × 2 400 et sans prendre plus
petit que le mode que le micrologiciel avait déjà posé, sauf le mode
natif. Le noir bref du départ est normal : Galet redemande d'abord le mode
du micrologiciel, sans l'avoir quitté, et n'essaie rien s'il ne revient
pas ; il appelle `SetMode` huit fois au plus. Si ce mode est refusé plus
tard, une fois l'écran ailleurs, Galet prend un mode utilisable, même plus
petit, plutôt que de laisser un écran perdu. Sur un écran de
1 200 lignes ou plus, le menu et les lignes du démarrage sont agrandis
deux fois (trois à partir de 2 400 lignes). Silex démarre dans ce mode.

**Si l'écran reste noir ou illisible au menu** : appuyer sur **Échap**
(plusieurs fois dès l'allumage si besoin : les touches frappées avant le
menu sont jetées, le menu attend trois secondes). Galet remet le mode
d'écran du micrologiciel et affiche le menu texte ; `1` ou Entrée y
démarre Silex, dans ce mode. Le choix ne dure que ce démarrage. Le mode
du micrologiciel retenu est celui de l'arrivée de Galet, même si un autre
système lancé depuis le menu en a posé un autre avant de revenir ; si
le micrologiciel refuse d'y revenir, le mode de Galet reste et le dit.
Un menu texte qui suit les flèches ne relance pas le compte à rebours.

**Si l'écran n'est pas à la résolution de la dalle** (image floue,
grossie) : les flèches **gauche** et **droite** du menu font défiler les
modes offerts, l'écran change à chaque appui et la ligne de l'écran,
sous le menu, dit où l'on en est (« choisi à la main (3 sur 7) »).
Entrée démarre Silex dans le mode affiché. Un mode que le micrologiciel
refuse laisse l'écran comme il était, et la même ligne le dit. Si elle
dit « plus grand mode offert par le micrologiciel » devant un écran
resté petit, c'est le micrologiciel qui n'offre rien de mieux : regarder
ses réglages (désactiver « CSM » ou « Legacy boot »). Seules les tailles
de 640 × 400 à 3 840 × 2 400 sont proposées ; la dalle ne borne pas ce choix (son EDID
peut être faux). Le choix ne dure que ce démarrage. Pour savoir pourquoi
Galet n'a pas pris de lui-même le bon mode : démarrer « Silex —
diagnostic » et photographier l'écran (voir « Lire l'écran »).

Avec plusieurs sorties graphiques (un micrologiciel en publie souvent
deux ou trois : sa console, et une par carte), Galet les lit toutes et
prend celle qui offre le mode natif de la dalle, sinon le plus grand
mode ; à égalité, une sortie matérielle plutôt que la console.

### Menu texte (secours)

Le menu texte d'avant 0.2.0, inchangé : `Silex boot menu`, une ligne
numérotée par système, `>` devant la ligne choisie, touches `1` à `9`
pour démarrer directement, flèches (qui bouclent) et Entrée. Galet le
prend quand le menu graphique n'est pas possible : pas de sortie
graphique (GOP), écran plus petit que 640 × 400 ou trop grand même
réduit par l'échelle, format de pixels à masques, mémoire refusée par le
micrologiciel, erreur du dessin ; et sur Échap. Une fois en texte, Galet
y reste jusqu'au démarrage, et l'écran reste dans le mode du
micrologiciel tant que le menu est là. Si le menu graphique n'a manqué
que de mémoire, Silex reçoit quand même le mode choisi.

La première ligne porte le nom du système et la version de son noyau
(`Silex (noyau 0.6.0)`), lue dans `\silex\kernel.elf` ; si elle ne peut pas être
lue, la ligne dit `Silex`, sans numéro — ce n'est pas une erreur. Ce
numéro n'est ni la version de Galet ni celle de Silex, que Galet ne
connaît pas.

### Après le choix de Silex

L'écran est effacé et le chargeur écrit ce qu'il fait, ligne après
ligne : `Démarrage de Silex...`, l'écran transmis au noyau, la lecture du
noyau et de l'image de démarrage, la carte mémoire, puis `boot: leaving
the firmware, starting the kernel`. Cette dernière ligne reste à l'écran :
ce qui s'affiche ensuite vient du noyau.

- **`boot: error: …`, deux phrases, puis `Appuyez sur une touche pour
  revenir au menu.`** : le chargement a échoué, rien n'a démarré. La
  première phrase dit ce qui se passe, la seconde (« Que faire : … »)
  quoi faire : réinstaller Silex ou démarrer depuis la clé (noyau absent,
  abîmé ou illisible), éteindre et rallumer (mémoire), activer NX ou
  désactiver la pagination à cinq niveaux dans les réglages du
  micrologiciel ; pour `cannot map kernel`, rien ne se règle d'ici : noter
  la ligne `boot: error` et la signaler. Le message reste jusqu'à une
  touche, qui ramène au menu (sans compte à rebours).
- **Bandeau rouge en haut de l'écran** : le chargeur s'est arrêté pour de
  bon — panique (« Galet : panique du chargeur », avec le message et
  l'endroit) ou micrologiciel qui refuse de passer la main (« Galet : le
  micrologiciel n'a pas passé la main au noyau »). Éteindre la machine
  par son bouton ; noter le texte du bandeau.
- **Dernière ligne `starting the kernel`, sans bandeau, et plus rien** :
  regarder les **pavés de couleur en bas à droite de l'écran** (depuis
  0.4.2), de gauche à droite ; le dernier dit jusqu'où le démarrage est
  allé. Aucun pavé : le chargeur n'arrive pas à écrire dans le tampon
  d'image de cette machine. Blanc : dernière ligne écrite. Jaune : heure
  lue. Orange : micrologiciel quitté. Rouge : carte mémoire et contrat
  écrits. Magenta : tables de pages du noyau chargées — s'il est le
  dernier, le noyau n'a pas été atteint ou s'est arrêté à sa première
  instruction. Cyan : noyau entré. Vert : tables du noyau en place — s'il
  est le dernier, le noyau tourne mais n'arrive pas à ouvrir l'écran.
  Bleu seul, sans texte (démarrage de diagnostic) : le noyau a ouvert
  l'écran et y écrit sans que rien n'arrive. Photographier l'écran entier.
- **Arrêt au pavé jaune** (depuis 0.4.3) : regarder la **rangée de petits
  pavés juste au-dessus**, quatre cases par tentative de sortie. Blanc :
  le chargeur demande la carte mémoire au micrologiciel. Bleu : il l'a
  reçue (magenta : le micrologiciel a rendu une erreur). Jaune : il
  demande à quitter le micrologiciel. Rouge : le micrologiciel a refusé,
  et la tentative suivante commence à droite. Si la dernière case est
  blanche, le micrologiciel n'est pas revenu de la lecture de la carte ;
  si elle est jaune, il n'est pas revenu de la demande de sortie. Seize
  cases et un bandeau rouge : il a refusé quatre fois.
- **En démarrage de diagnostic**, la ligne `boot: cpu: cr0 … mtrr …` donne
  l'état du processeur laissé par le micrologiciel : à joindre à tout
  rapport.
- **`boot: screen: <largeur>x<hauteur> <RGB|BGR> at <adresse>, <raison>`**
  (à chaque démarrage) : le mode d'écran retenu, l'adresse physique du
  tampon d'image, et pourquoi ce mode — `native mode of the panel
  (EDID)`, `largest mode offered (no EDID)`, `largest mode offered
  within the panel and 3840x2400`, ou `firmware mode kept (…)` avec la
  cause (menu texte ou mode sûr, aucun autre mode utilisable, `SetMode`
  refusé, pas de tampon d'image dans le mode choisi, ou `larger than any
  mode the loader may choose` : le micrologiciel avait déjà un mode plus
  grand que tout ce que Galet peut choisir, il n'est pas réduit ;
  `SetMode did not give the chosen mode` : accepté sans effet, ou un autre
  mode posé ; `no way back to it, nothing tried` : le micrologiciel ne
  sait pas remettre son propre mode, Galet n'y touche pas). `chosen mode
  undone by the firmware` : le mode du menu a été défait avant Silex, et
  n'a pas pu être reposé ;
  `left there by the firmware, which did not go back` : un essai a échoué
  et le mode du départ n'est pas revenu ; l'écran est dans un mode
  utilisable s'il y en avait un à prendre. Suivi de
  `, firmware had <largeur>x<hauteur>` quand Galet a changé le mode ;
  `mode chosen by hand in the menu` après les flèches gauche et droite.
  À joindre à tout rapport.
- **`boot: gop: <n> handles, using #<k>`** : le nombre de sorties
  graphiques (poignées GOP) du micrologiciel et celle que Galet a prise.
  Puis, pour celle-là (pour **toutes** en démarrage de diagnostic) :
  - `boot: gop #<k>: <device|no device path>, now <L>x<H>, <n> modes,
    largest <L>x<H>, best usable <L>x<H>, skipped: <n> <raison>, …` — une
    sortie matérielle ou la console du micrologiciel, son mode courant,
    combien de modes elle offre, le plus grand, le meilleur que Galet
    sait prendre, et combien sont écartés par raison : `blt only` (pas de
    tampon d'image), `bit mask` (pixels ni RGB ni BGR sur huit bits),
    `under 640x400`, `over 3840x2400`, `over the panel` (plus grand que
    la dalle de l'EDID) ; `none usable` si aucun ne convient ;
  - `boot: gop #<k>: edid active <L>x<H>|none|unreadable (<n> bytes),
    discovered …` — ce que donnent les deux protocoles EDID de cette
    sortie, et `panel <L>x<H> read on another handle (a hint, bounds
    nothing)` quand la dalle est lue sur une autre (son mode natif est
    pris s'il est offert, rien n'est écarté pour elle) ;
  - `boot: gop #<k>: sizes: 640x480 800x600 …` (en diagnostic) — **toutes**
    les tailles que cette sortie offre, dans son ordre, avec la raison
    de celles que Galet ne sait pas prendre (`1024x768(blt only)`) : si
    la taille de la dalle n'y est pas, le micrologiciel ne l'offre pas ;
  - `boot: gop #<k>: larger modes skipped: <L>x<H> <raison>, …` — les
    quatre plus grands modes écartés au-dessus du mode retenu : ce qui
    explique un écran plus petit que la dalle.
- **`boot: gop: nothing above <L>x<H> is offered: look at the firmware
  setup (CSM or legacy boot off)`** : l'écran est resté à 1 024 × 768 ou
  moins parce qu'aucune sortie n'offre mieux. Galet n'y peut rien ; dans
  les réglages du micrologiciel, désactiver « CSM » ou « Legacy boot »,
  ou choisir le démarrage UEFI seul.
- **`boot: mode: asked <L>x<H>, SetMode ok|refused (status 0x…), now
  <L>x<H>, firmware started in <L>x<H>`** : le mode demandé au
  micrologiciel, sa réponse (le code UEFI d'un refus), le mode où
  l'écran se trouve, et celui où le micrologiciel l'avait mis ; après un
  refus, la demande suivante est sur la même ligne (`; asked …` : les
  trois premières et la dernière, `<n> others failed` entre elles) ;
  `already set, SetMode not called` si c'était déjà le sien et l'est
  encore, `was set at the time, SetMode not called` s'il l'était au moment
  du choix et ne l'est plus ; après `now <L>x<H>`, qui a défait le mode :
  `(undone by the firmware, set again)`, `(chosen mode undone by the
  firmware)` ou, après le menu texte, `(was <L>x<H> before the firmware
  text console wrote)` ; `none asked`
  si rien n'a été demandé. Un mode accepté peut quand même être écarté :
  `SetMode ok but nothing changed`, `SetMode ok but the screen went to
  <L>x<H>` (un autre mode que celui demandé), `SetMode ok but no
  framebuffer`, `SetMode ok but framebuffer of <n> bytes for <m>` (tampon
  annoncé, tampon nécessaire) ; `SetMode ok, framebuffer holds only <n>
  rows` : le mode est gardé, les lignes du bas ne servent pas. Une ligne
  qui finit par ` [...]` est coupée : la suite ne tenait pas.
- **`boot: choix: <n> modes, au depart <L>x<H> (no <k>), pris <L>x<H> ;
  <raison> : <L>x<H> … ; pas plus grands : <n>`** (en diagnostic, sans
  accents) : le mode à l'arrivée de Galet et son numéro, le nombre de
  modes, le mode pris, puis les autres par raison (`SetMode refuse`,
  `SetMode sans effet`, `SetMode ailleurs`, `sans tampon`, `tampon trop court`, `plus grands
  que la dalle`, `au-dela de 3840x2400`, `sans tampon direct`, `pixels
  inconnus`, `trop etroits`, `non essayes` : le mode pris passait avant,
  ou les huit `SetMode` étaient faits ;
  six tailles au plus par raison). `decrit autrement dans la liste` ou
  `hors liste` après le numéro : le micrologiciel ne décrit pas son
  propre mode comme dans sa liste ; `change par le micrologiciel, remis`
  (ou `non repris`) : il a défait le mode avant le démarrage de Silex.
- **`boot: menu: graphical`** ou **`boot: menu: text (<raison>)`** : le
  menu montré, et pourquoi il était en texte (`console` : Échap).
- **En démarrage de diagnostic**, ces lignes restent à l'écran : `boot:
  screen report above; press a key to go on (goes on alone after 30 s)`.
  L'écran est vidé avant ce rapport, qui tient ainsi d'une pièce.
  C'est l'écran à photographier quand la résolution n'est pas la bonne ;
  une touche, ou trente secondes, et le démarrage continue.
- **`boot: smbios: …`** (à chaque démarrage) : `version <M>.<m> (_SM3_
  entry point), handed to the kernel` (ou `_SM_`) quand le point d'entrée
  SMBIOS du micrologiciel est remis au noyau ; `none in the configuration
  table` quand le micrologiciel n'en annonce pas ; `<ancre> entry point
  refused (<raison>), nothing handed to the kernel` quand il est annoncé
  mais pas recevable — `null address`, `not in firmware memory` (hors de
  ce que la carte mémoire attribue aux données du micrologiciel : non
  lu), `no anchor`, `bad length`, `bad checksum`, `bad intermediate
  anchor or checksum`. La ligne ne porte jamais rien de ce que les tables
  contiennent (fabricant, modèle, numéros de série) : Galet ne les lit
  pas.
- **`boot: warning: no screen for the kernel: …`** : le mode d'écran du
  micrologiciel n'est pas de ceux où le noyau sait écrire ; il démarre
  sans écran.

## 2. Administrateur

- **Messages du chargement** : `boot: memory map: <n> entries, <m> RAM
  ranges (limit 256)` donne le nombre de morceaux de mémoire vive de la
  machine ; au-delà de 256, `boot: error: cannot map kernel: too many
  memory ranges`. `boot: warning: no boot image…` : `\silex\boot.img`
  manque, le noyau s'arrêtera sans `init`.

- **Installation** : `BOOTX64.EFI` (archive de la version, ou
  `cargo xtask dist`) dans `\EFI\BOOT\` de la partition EFI ; le noyau et
  l'image de démarrage dans `\silex\kernel.elf` et `\silex\boot.img`.
- **Journal du noyau** : à chaque démarrage, Galet cherche le journal
  laissé en mémoire par le démarrage précédent (région de 64 Kio à la
  plus basse adresse libre à partir de 1 Mio), le vérifie (signature,
  bornes, deux sommes CRC-32) et l'écrit dans `\silex\dmesg.log` ;
  l'ancien devient `\silex\dmesg.old`. Lignes `dmesg: …` (voir le
  README) : `no previous kernel log` est l'état normal après une mise
  sous tension. Le volume doit être inscriptible ; sinon `dmesg: warning:
  … NOT written`, sans autre conséquence. Depuis 0.4.1 le fichier écrit
  est relu et comparé octet pour octet au journal vérifié ; différent ou
  illisible, il est supprimé (`read back differs, file removed`,
  `cannot read the file back, file removed`, `no memory to read the file
  back, file removed`) et le journal reste en mémoire pour le démarrage
  suivant du chargeur. Depuis 0.8.2, un fichier que le volume refuse de
  supprimer n'est jamais réécrit par-dessus (sa fin survivrait) :
  `dmesg.old` reste celui d'avant, `dmesg.log` aussi (`cannot create the
  file`), et une copie `dmesg.old` dont l'écriture échoue est supprimée.
- **Taille** : 313 856 octets en 0.11.2 (311 808 en 0.11.1, 301 056 en 0.11.0, 300 032 en 0.10.0, 296 960 en
  0.9.0, 294 912 en 0.8.2, 294 400 en 0.8.1, 267 776 en 0.5.0, 256 000 en
  0.4.2, 254 464 en 0.4.1, 253 440 en 0.4.0, 245 760 en 0.3.1, 222 208 en 0.3.0, 212 992 en
  0.2.0 ; les deux
  icônes pèsent 4 608 octets) ; plafond de 327 680 octets
  (320 Kio) vérifié par `cargo xtask size`, `check`, la CI et `dist`.
- **Thème** : sombre par défaut (charte de Jaspe, schéma par défaut
  Galet, accent bleu-vert).
  Thème clair : construire avec la fonctionnalité `theme-light`
  (`cargo build --release -p galet --target x86_64-unknown-uefi
  --features theme-light`). Le thème n'est jamais lu au démarrage : un
  réglage en variable NVRAM serait une entrée de plus, à décider.
- **Écran** : depuis 0.5.0, Galet choisit le mode du menu graphique (la
  résolution native de la dalle selon l'EDID, sinon le plus grand mode
  offert ; flèches gauche et droite pour un autre) et le transmet au
  noyau ; le menu texte, la console de secours et le lancement d'un autre
  système retrouvent le mode du micrologiciel.
- **Sécurité** : le menu ne lit que ce que lisait le menu texte
  (variables `BootOrder` et `Boot####`, touches). Les libellés sont
  bornés à 64 octets et réduits à l'ASCII imprimable (accents ôtés,
  `œ` en `oe`, `?` pour le reste ; une description faite d'espaces est
  remplacée par le nom de la variable), tous
  présents dans l'atlas de glyphes. Aucune police n'est lue ni analysée :
  les glyphes sont pré-rendus à la compilation et vérifiés par le
  compilateur. La mémoire du menu (tampon arrière de la taille de
  l'écran + 1 Mio) est prise d'un bloc avant le menu et rendue avant tout
  lancement ; si le micrologiciel la refuse, menu texte. Un tampon
  d'image plus petit que son mode n'est jamais écrit (`Blt` le
  remplace). Tant que la signature du noyau n'est pas vérifiée, le risque
  *evil maid* reste entier (conception de Silex).
- **Icônes** : seules deux icônes existent, pré-rendues dans le binaire
  (le logo de Silex, depuis le fichier SVG canonique de Jaspe, et
  `computer` d'IconPark) ; l'icône d'une ligne suit son genre (Silex ou
  chaînage), jamais une donnée lue. Aucun SVG n'est lu au démarrage.

### Galet ou GRUB

Galet remplace GRUB **pour démarrer Silex** ; il ne le remplace pas en
général. Le tableau dit ce que chacun fait, fonction par fonction. Pour
GRUB (GRUB 2), n'y figure que ce qui est établi ; ce qui ne l'a pas été
pour cette page est noté « à vérifier ».

| | Galet 0.11.2 | GRUB 2 |
|---|---|---|
| Langage | Rust, `no_std`, aucun C (vérifié par le banc) | C, un peu d'assembleur |
| Taille | un fichier, `BOOTX64.EFI`, 294 400 octets mesurés sur la 0.8.0, au même code (plafond de 320 Kio tenu par le banc) | une image construite par `grub-mkimage` plus des modules ; la taille dépend des modules embarqués (non mesurée ici : à vérifier) |
| Micrologiciels | UEFI x86_64 seulement | BIOS, UEFI (x86, ARM, RISC-V…), coreboot, IEEE 1275 et d'autres |
| Systèmes démarrés | Silex (noyau Basalte, par son contrat de démarrage) ; les autres systèmes seulement en lançant leur chargeur EFI connu du micrologiciel (entrées `Boot####`) | Linux, Multiboot et Multiboot 2, les BSD, Xen, et tout autre chargeur par chaînage |
| Systèmes de fichiers lus | aucun pilote : la partition EFI (FAT), par le micrologiciel | ext2/3/4, Btrfs, XFS, FAT, NTFS, ISO 9660, ZFS et d'autres ; LVM et RAID logiciel |
| Secure Boot | non : binaire non signé, pas de `shim`, aucune signature vérifiée sur le noyau | oui dans les distributions (avec `shim`) ; signatures détachées des fichiers |
| Chiffrement | aucun | ouvre un volume LUKS ; LUKS2 seulement en partie (état actuel : à vérifier) |
| Mot de passe | aucun | entrées et ligne de commande protégées par mot de passe |
| Configuration | aucune : pas de fichier, entrées déduites (Silex, puis ce que le micrologiciel connaît), délai fixe de 3 s | `grub.cfg`, langage de script, variables conservées, édition des entrées et ligne de commande au démarrage |
| Dépannage au démarrage | entrée « Silex — diagnostic », rapport de l'écran, phrases d'erreur ; pas de ligne de commande | ligne de commande complète (`ls`, `set`, `linux`, `chainloader`…), mode de secours |
| Thèmes | deux, fixés à la compilation (sombre, clair), charte de Silex | thèmes graphiques (`gfxmenu`), images, polices |
| Réseau | aucun | PXE, TFTP, HTTP |
| Résolution native | cherchée d'office : EDID, toutes les sorties GOP, plus grand mode sinon, mode du micrologiciel jamais réduit ; choix à la main par ← et → | `gfxmode` (`auto` ou une liste de modes), `videoinfo` pour les lister ; lecture de l'EDID pour `auto` : à vérifier |
| Mode sûr | Échap : mode d'écran du micrologiciel et menu texte | console texte par réglage (`GRUB_TERMINAL=console`) ; repli automatique : à vérifier |
| Sûreté mémoire | Rust ; `unsafe` cantonné aux entrées-sorties UEFI de `boot/`, bibliothèques sans `unsafe`, passées sous Miri | C ; des failles de corruption de mémoire y ont été corrigées (CVE-2020-10713, « BootHole ») |
| Essais | essais de l'hôte, Miri, 63 scénarios QEMU (OVMF) à chaque version | une suite d'essais existe (`make check`) ; son étendue : à vérifier |
| Matériel éprouvé | QEMU, et un portable du commerce | des décennies d'usage, sur d'innombrables machines |
| Installation | copier un fichier dans la partition EFI | `grub-install`, `grub-mkconfig`, intégrés aux distributions |
| Licence | MIT ou Apache 2.0 | GPL 3 ou ultérieure |

Ce que GRUB fait et que Galet ne fait pas : démarrer autre chose que
Silex sans passer par un autre chargeur, lire un système de fichiers,
ouvrir un volume chiffré, démarrer par le réseau, tourner ailleurs que
sur un PC UEFI x86_64, se configurer, se scripter, se réparer à la main
depuis une ligne de commande, démarrer sous Secure Boot.

## 3. Développeur

### Architecture

| Crate | Rôle | `unsafe` |
|---|---|---|
| `galet-bootmenu` | entrées `Boot####`, machine à états et texte du menu de secours, attente touche-ou-tick | non |
| `galet-gfx` | menu graphique : `choose_output` (tampon d'image, `Blt` ou texte, avec la raison), `arena_bytes`, `GfxMenu` (sur `jaspe_boot::BootMenu::with_icons`, liste qui boucle par `set_wrap`, ticks de 100 ms ramenés aux secondes de Jaspe), `entry_icon` (logo de Silex pour la ligne 0, « autre système » sinon), thème, empreinte des images | non |
| `galet-heap` | table de bits de l'arène (unités de 64 octets, alignement jusqu'à une page, libération vérifiée, occupation et pic) | non |
| `galet` (`boot/`) | entrées-sorties UEFI : `heap.rs` (allocateur global sur l'arène), `gfx.rs` (GOP, recopie directe ou `Blt`, boucle du menu), `trace.rs` (lignes `gfx:` des constructions de test), `menu.rs` (choix graphique ou texte, lancements) | oui, documenté bloc par bloc |

Le texte du menu vient de `jaspe-boot` en source `atlas` (jamais
`engine`) : un test de `xtask` le vérifie dans `Cargo.toml`.
`Ui::set_atlas` (rastériseur d'icônes) n'est jamais appelé : les deux
icônes de tête sont des poids par plan pré-rendus, teints sans
rastériseur ni allocation par `jaspe-boot`.

### Mémoire

`tests/memoire.rs` de `galet-gfx` consigne chaque allocation du menu
(neuf entrées) sur l'hôte et la rejoue dans `galet-heap` à la taille que
prend Galet : l'interface culmine à 20 992 octets en plus du tampon
arrière, de 640 × 400 à 1 920 × 1 080 ; sur 400 changements de choix,
l'occupation revient au même octet près et le pic ne grandit pas.
L'interface culmine à 22 016 octets en 0.3.0 (20 992 en 0.2.0, avant les
icônes). Sous QEMU (1 280 × 800), l'arène de 5 140 480 octets culmine à
4 108 224 (8 204 224 avec le tampon du `Blt`) et est rendue entière.

### Banc de test

`cargo xtask check` : formatage, clippy, tests de l'hôte, contrôle
« aucun C » (`no-c` : ni crate `-sys`, ni `cc`, `cmake`, `bindgen`,
`pkg-config`, pour l'hôte et la cible UEFI), Miri (`galet-bootmenu`,
`galet-gfx`, `galet-heap`), clippy UEFI (la variante de version, puis
toutes les variantes d'essai ensemble), taille, puis les scénarios
QEMU. Chaque étape doit produire ses résultats attendus
(`check::Expect` : ligne `Finished`, un `test result: ok.` par
exécutable de test, lignes de taille et de `no-c`, autant de scénarios
réussis qu'annoncés), sinon la porte échoue ; la CI lance chaque étape
par `cargo xtask step <étape>`. Les fichiers de travail des tests de
`xtask` vont dans `target/essais/`, jamais sous `/tmp`. Les scénarios graphiques capturent l'écran par le
moniteur de QEMU (`stop`, `screendump`, `cont`) quand la trace annonce
l'image voulue, et la comparent au pixel près au menu rendu sur l'hôte à
la même taille (`xtask/src/screen.rs`) ; une capture qui diffère laisse
l'image attendue à côté (`target/screens/<scénario>/<nom>.attendu.ppm`).
Le dossier des captures est vidé avant chaque scénario (un dossier en
lecture seule le fait échouer : essai fait en 0.3.0, où une capture
périmée passait auparavant pour neuve) et chaque capture est relue comme
fichier ordinaire de taille bornée.
Les empreintes des images de référence en 1 280 × 800 sont figées dans
`galet-gfx` (`the_reference_images_are_unchanged`).

Le choix du mode d'écran est décidé dans `galet-gfx` (`modes.rs` :
`edid_native`, `verdict`, `survey`, `select`, `pick_head`, `step_mode`,
`scale_for`, testés sur l'hôte et sous Miri) ;
`boot/src/gfx.rs` lit toutes les poignées GOP, pose le mode, le remet et
en rend compte (`report`). Scénarios : `mode-report` (rapport du
démarrage de diagnostic, pause), `mode-step` et `mode-step-refused`
(flèches gauche et droite), `mode-two-cards` (deux cartes, trois
poignées GOP),
`gfx-default` (plus grand mode de la liste d'OVMF, échelle 2),
`mode-small-list` (autre liste : VGA à 8 Mio de mémoire vidéo),
`mode-1360` (4 Mio : 1 360 × 768),
`mode-edid` (`selftest-edid`), `mode-console`, `mode-console-diagnostic`
et `mode-console-escape` (`selftest-console-mode` : mode natif en place,
console texte qui remet 800 × 600), `mode-refused`
(`selftest-setmode-refused`), `mode-refused-escape` (refus puis Échap :
la raison du refus reste), `mode-refused-chainload` (refus puis autre
système : console effacée avant son lancement), `gfx-framebuffer-null`
(tampon d'image nul : menu par `Blt`), `gfx-step-fallback` (repli après
une flèche, sans compte à rebours), `gfx-return-mode` (un autre système
change le mode et revient), `mode-refused-once` (premier `SetMode`
refusé, mode suivant pris), `mode-tiny-list` (2 Mio de mémoire vidéo :
rien au-delà de 832 × 624, et la ligne qui le dit), `gfx-escape` (mode sûr), `gfx-keys`
(mode du micrologiciel remis avant un autre système), `handoff-marks`
(lignes écrites par le chargeur, vues à la capture).

### Habillage du menu et phrases d'erreur

`galet_gfx::dress` écrit autour du panneau de `jaspe-boot`, dans le
tampon où le menu vient d'être rendu (le menu réduit, aux échelles 2 et
3 : l'habillage est agrandi avec lui ; par `Blt` comme par le tampon
d'image) : `BRAND` et la version en haut, `screen_line` (taille et
`ScreenNote` : raison du mode, ou résultat du choix manuel) et `KEYS`
(`key_rows` : autant de lignes qu'il faut) en bas, couleur `texte_doux`
de la palette. Les bandes sont décidées au premier rendu : une bande où
tout n'est pas du fond appartient au menu et n'est pas écrite. Les
scénarios comparent l'écran au même rendu, note comprise (`Screen::note`
du banc). Les empreintes de référence de `lib/gfx/src/menu.rs` laissent
de côté la bande du haut, qui porte la version.

`galet_bootmenu::advice` donne, pour chaque `Trouble` (ce que
`BootError::trouble` fait d'une erreur du chargement), deux phrases : ce
qui se passe, et « Que faire : … ». `Spoken` les écrit sans accents
quand la console du micrologiciel ne les a pas. Toute nouvelle erreur
doit avoir ses deux phrases (l'essai `every_trouble_says_what_happens_and_what_to_do`).

### Choix du mode d'écran

`galet_gfx::survey` (dalle de la sortie : elle borne), `survey_unbound`
(dalle lue ailleurs : un indice), `pick_head` (quelle sortie),
`Sizes` et `Larger` (lignes du rapport). La pose est dans
`lib/gfx/src/choose.rs`, derrière le trait `Gop` : `Modes` (la liste, par numéro,
256 `QueryMode` au plus), `choose` (essaie le retour, puis les meilleures
tailles, `MAX_SETS` = 8 `SetMode` en tout par choix ; rien de plus petit que le mode
du départ, sauf le mode natif), `apply` (choix à la main, mêmes
précautions), `Entry` (revenir au mode du départ et le vérifier), `rescue`
(quitter un écran inutilisable quand ce retour échoue), `lines_after`
(après le menu graphique, plus aucun appel à la console du micrologiciel),
`hold` (relire avant Silex, puis juste avant la sortie ; un `SetMode`, huit
au plus si l'écran ne sert plus à rien), `Told` (ligne `boot: choix:`) ; `fit_rows` borne un mode à son tampon,
`framebuffer_fits` garantit pas × hauteur × 4 ≤ taille annoncée, ce que le
noyau suppose. Les essais y
branchent un micrologiciel simulé (`Fake`) : tout nouveau défaut de
matériel s'y ajoute d'abord. `boot/src/gfx/` branche le vrai GOP, et
`report` écrit les lignes `boot: gop` et `boot: mode`. Les plafonds
sont `MAX_WIDTH` × `MAX_HEIGHT` (3 840 × 2 400).

### SMBIOS

`galet_bootmenu::find_smbios` (`lib/bootmenu/src/smbios.rs`, sans
`unsafe`, testé sur l'hôte et sous Miri avec une fausse mémoire qui fait
échouer toute lecture non permise) choisit l'adresse à transmettre :
SMBIOS 3 d'abord, sinon SMBIOS, avec les règles que le noyau applique au
point d'entrée (`basalte_acpi::smbios`). `boot/src/main.rs` lit les deux
GUID dans la table de configuration, `boot/src/memory.rs` répond pour la
carte mémoire (`in_firmware_data`, sur `basalte_boot_info::in_firmware_data`)
et écrit `BootInfoSmbios` après le `BootInfo` ; le tableau des régions
commence après cette suite. Scénarios : `smbios`, `smbios-3`,
`smbios-unreadable`.

### Mettre à jour Jaspe

Voir le README (« Mettre à jour la révision de Jaspe »). Si l'image du
menu change, le test des empreintes échoue : vérifier les nouvelles
captures (`target/screens/`), mettre à jour les empreintes et les images
de `docs/captures/` (converties des captures PPM), et le dire dans le
CHANGELOG.
