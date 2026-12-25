# Galet

**État : 0.11.2 — le menu de démarrage est dessiné par Jaspe, la boîte à
outils graphique de Silex, chaque entrée porte son icône (le logo de
Silex en regard de Silex), Silex y porte la version de son noyau et une
entrée « Silex — diagnostic » ; Galet choisit le mode d'écran (la
résolution native de la dalle, jusqu'à 3 840 × 2 400, sans jamais
réduire le mode que le micrologiciel a posé) parmi toutes les
sorties graphiques du micrologiciel, écrit autour du menu son nom, le
mode d'écran et l'aide des touches, dit ce qu'il a vu et fait (lignes
`boot: gop`, `boot: mode`, gardées à l'écran en diagnostic), laisse
choisir le mode à la main (flèches gauche et droite) et agrandit menu
et texte sur les écrans à haute densité ; le journal du noyau du démarrage
précédent est retrouvé et écrit dans `\silex\dmesg.log` ; le point
d'entrée SMBIOS du micrologiciel, vérifié, est remis au noyau ; Galet suit
Basalte 0.10.1 (contrat de démarrage 11) et Jaspe 0.41.5.**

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
cela tient dans un binaire de **313 856 octets** en 0.11.2 (plafond de
320 Kio vérifié à chaque commit : 13 824 octets de marge ; 267 776 en
0.5.0). Le menu apparaît en
**12 à 26 ms** après l'entrée du chargeur sous QEMU avec KVM, scénarios
graphiques lancés un à un (premier rendu plein écran en 1 280 × 800 :
6 à 18 ms), puis seul ce qui change est redessiné.

| Thème sombre (par défaut) | Thème clair (`theme-light`) | Après une flèche (bas) |
|---|---|---|
| ![sombre](docs/captures/menu-sombre.png) | ![clair](docs/captures/menu-clair.png) | ![touche](docs/captures/menu-touche.png) |

L'écran entier, avec ce que Galet écrit autour du menu (son nom et sa
version, le mode d'écran et sa raison, l'aide des touches) :

![L'écran entier du menu, habillage compris](docs/captures/ecran-entier.png)

Ces images sont des captures réelles de l'écran de QEMU (`screendump`,
en 2 560 × 1 600 où le menu est à l'échelle 2, réduites ici de moitié),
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

Le menu est toujours montré : il propose Silex, puis jusqu'à sept autres
systèmes connus du micrologiciel, puis **« Silex — diagnostic »** (dans
le menu texte : `Silex - diagnostic`), neuf entrées au plus, une touche
chiffre chacune. Silex démarre au bout de 3 s sans touche. Jusqu'à 0.3.1
le menu n'apparaissait que s'il existait un autre système : un Silex seul
n'aurait pas pu être démarré en diagnostic.

**Diagnostic.** La dernière entrée démarre le même noyau avec le drapeau
de diagnostic du contrat de démarrage (`BOOT_INFO_DIAGNOSTIC`) : le noyau
(Basalte 0.6.20 et suivants) redémarre alors la machine à chaud dix
secondes après le repos, et aussitôt après une panique, pour que Galet
retrouve son journal — sur une machine sans port série, c'est le moyen
de lire ce que le noyau a dit. Galet l'annonce avant de passer la main
(`boot: diagnostic boot: …`).

- **Graphique** (par défaut) : flèches haut et bas, qui bouclent (haut
  sur la première ligne va à la dernière, bas sur la dernière à la
  première, comme le menu texte), Début et Fin, Entrée démarre,
  Échap passe au menu texte (console de secours) ; toute touche arrête le
  compte à rebours et affiche l'aide. Dessiné dans le mode d'écran que
  Galet a choisi (voir « Mode d'écran » plus bas ; le noyau reçoit le
  même), à partir de 640 × 400, pixels RGB ou BGR écrits directement
  dans le tampon d'image, ou posés par `Blt` (mode `PixelBltOnly`,
  tampon d'image annoncé trop petit). Sur un écran de 1 200 lignes ou
  plus, le menu est dessiné réduit puis agrandi un nombre entier de fois
  (2 à partir de 1 200 lignes, 3 à partir de 2 400) : police et icônes
  gardent leur taille à l'œil. Thème sombre de la charte, ou clair si le chargeur
  est construit avec la fonctionnalité `theme-light` : rien n'est lu au
  démarrage pour le choisir. Chaque entrée porte une icône de tête :
  le logo de Silex pour Silex, l'icône « autre système » pour un
  chaînage ; l'icône suit le genre de l'entrée, jamais une donnée lue :
  seules ces deux icônes embarquées existent.
- **Texte** (repli) : l'ancien menu, inchangé (touches `1` à `9`,
  flèches qui bouclent), quand il n'y a pas de GOP, que le mode est en
  `PixelBitMask`, trop petit ou trop grand, que l'arène ne peut être
  prise, que Jaspe rend une erreur ou que `Blt` échoue, ou sur Échap ;
  après un repli, le menu reste en texte, et l'écran dans le mode du
  micrologiciel.

**Mode d'écran.** Avant le menu graphique, Galet énumère les modes de la
sortie graphique (GOP) et prend la **résolution native de la dalle**,
lue dans son EDID (`EFI_EDID_ACTIVE_PROTOCOL`, sinon
`EFI_EDID_DISCOVERED_PROTOCOL`) ; sans EDID lisible, le plus grand mode
offert. Un micrologiciel publie souvent plusieurs sorties graphiques (sa
console, et une par carte) : Galet les lit **toutes** et prend celle qui
offre le mode natif de la dalle, sinon le plus grand mode, à égalité une
sortie matérielle plutôt que la console (jusqu'à 0.5.0 il ne lisait que
la première). Seuls comptent les modes directs de 32 bits (RGB ou BGR), d'au
moins 640 × 400 et d'au plus **3 840 × 2 400** (2 880 × 1 800 jusqu'à
0.7.0 : rien ne justifiait cette limite, le bureau de Silex couvre
3 840 × 2 160 et se centre au-delà), jamais plus grands que la dalle
quand c'est la sortie elle-même qui donne son EDID ; si le mode natif
n'est pas offert ou dépasse cette limite, la plus grande surface qui
reste (1 920 × 1 080 avant 1 280 × 800, même sur une dalle 16:10 : les
proportions de la dalle ne départagent que des surfaces égales), dans le
sens de la dalle, ou en paysage sans EDID, si un tel mode atteint les
trois quarts de la plus grande. Une bande (plus de quatre fois plus
longue que large) n'est prise que faute de mieux. Un EDID lu sur une autre
sortie n'est qu'un indice (son mode natif est pris s'il est offert, il
n'écarte rien : ce peut être celui d'un autre écran). Le menu, les
lignes du démarrage et le noyau suivent ce mode.

**Galet ne choisit pas de mode plus petit que celui du micrologiciel**,
sauf le mode natif de la dalle. Si le micrologiciel a déjà posé un
mode plus grand que celui que Galet retiendrait (une dalle au-delà de
3 840 × 2 400, par exemple), ce mode reste. Avant de quitter un écran qui
marche, Galet redemande une fois le mode où il se trouve et relit
l'écran ; si ce mode n'est pas dans la liste ou ne revient pas, il
n'essaie rien et le dit. Cet essai se fait sans quitter le mode : il
n'exclut pas un refus une fois l'écran ailleurs. Dans ce cas, **Galet ne
finit pas sur un écran inutilisable s'il existe un mode utilisable
atteignable dans le budget** : il demande les modes restants, du plus
proche de celui du départ au plus petit, puis les plus grands. Le
mode réellement posé est relu après chaque `SetMode`, et c'est lui qui
est jugé. Si `SetMode` refuse le mode retenu, l'accepte sans rien changer
ou en pose un autre, ou si ce mode n'a pas de tampon d'image où écrire,
Galet essaie le meilleur des tailles restantes, puis remet le mode du
micrologiciel et vérifie qu'il est revenu. `SetMode` est appelé **huit
fois au plus**, essai du retour et retour compris, soit cinq ou six
tailles, les meilleures d'abord : au-delà, un mode qui marcherait n'est
pas essayé d'office, les flèches du menu le permettent. Le noyau ne
reçoit jamais plus de pas × hauteur × 4 octets que le tampon n'en
annonce : s'il manque un huitième des lignes au plus, le mode est gardé,
borné aux lignes entières qui tiennent (celles du bas ne servent pas) ;
au-delà, ou si ce qu'il en reste est plus petit que l'écran du départ, le
mode est écarté. Juste avant de démarrer Silex,
le mode est relu, et posé une seconde fois si le micrologiciel en a
changé. Quand rien au-delà de 1 024 × 768 n'est offert,
Galet n'y peut rien et le dit (`boot: gop: nothing above … is offered:
look at the firmware setup (CSM or legacy boot off)`) : c'est le réglage
du micrologiciel qu'il faut regarder.
La ligne `boot: screen:` dit le mode retenu et pourquoi ; les lignes
`boot: gop`, `boot: mode` et `boot: menu` disent ce que le micrologiciel
offrait, ce qui a été écarté et pourquoi, l'EDID lu, le mode demandé et
la réponse de `SetMode` (le détail est dans le manuel, « Lire l'écran »).
Dans l'entrée **« Silex — diagnostic »**, ces lignes portent sur toutes
les sorties graphiques, donnent pour chacune **toutes les tailles
offertes** (`boot: gop #k: sizes: …`), résument le choix en français
(`boot: choix: …` : mode du départ, nombre de modes, mode pris, raison de
chaque mode écarté), partent du haut d'un écran vidé
et restent à l'écran jusqu'à une touche (trente secondes au plus) :
c'est l'écran à photographier quand la résolution n'est pas celle de la
dalle, et une seule photo doit suffire à dire pourquoi.

**Autour du menu.** Galet écrit autour du panneau, dans la police et
les couleurs du menu : en haut son nom (« Galet · Amorceur ») et sa
version ; en bas le mode d'écran et sa raison en clair (« Écran :
2560 × 1600 — mode natif de la dalle »), puis l'aide des touches (haut
et bas, Entrée, gauche et droite pour le mode d'écran, Échap pour le
menu texte), toujours visible, compte à rebours compris. Rien n'est
animé. Une bande que le menu occupe déjà n'est pas écrite.

**Choix manuel : flèches gauche et droite.** Dans le menu graphique, ←
et → font défiler les modes offerts (de 640 × 400 à 3 840 × 2 400, sans
égard pour la dalle : son EDID peut être faux) ; l'écran change à chaque
appui, la ligne de l'écran sous le menu dit lequel (« Écran : 1920 ×
1200 — choisi à la main (3 sur 7) »), et Entrée démarre Silex avec. Un
mode refusé par le micrologiciel laisse l'écran comme il était, et la
même ligne le dit.

**SMBIOS.** Si la table de configuration de l'UEFI annonce un point
d'entrée SMBIOS 3 (ancre `_SM3_`), sinon SMBIOS (ancre `_SM_`), Galet le
vérifie — il doit tenir dans la mémoire que la carte mémoire attribue aux
données du micrologiciel, porter son ancre, une longueur possible et des
sommes de contrôle justes ; rien n'est lu avant que la carte ne l'ait
permis — puis remet son adresse au noyau : huit octets juste après le
`BootInfo`, annoncés par le bit 5 des drapeaux (`BOOT_INFO_SMBIOS`,
contrat de Basalte depuis 0.8.2, version 11 inchangée). Un point d'entrée
absent ou refusé : rien n'est transmis, rien d'autre ne change. Galet ne
lit que le point d'entrée, jamais la table de structures (elle porte les
numéros de série de la machine), et la ligne `boot: smbios:` ne dit que
la version de SMBIOS et le format, ou la raison du refus.

**Mode sûr : Échap.** Si l'écran reste noir ou illisible dans le mode
choisi, appuyer sur **Échap** pendant le menu (trois secondes, puis
Silex démarre ; les touches frappées avant le menu sont jetées, on peut
donc appuyer plusieurs fois dès l'allumage) : Galet remet le mode
d'écran du micrologiciel, affiche le menu texte, et Silex démarre dans
ce mode (`boot: screen: …, firmware mode kept (text menu, safe mode)`).
Le menu texte, la console de secours et le lancement d'un autre système
se font toujours dans le mode du micrologiciel : sa console texte ne
connaît que celui-là.

**Nom de l'entrée.** La première ligne nomme le système et la version de
son **noyau** : `Silex (noyau 0.6.0)`. La version de Silex lui-même
n'est écrite dans aucun fichier que Galet lise : il ne la dit pas
(jusqu'à 0.11.1, `Silex 0.6.0` la laissait croire). Celle du noyau est lue dans le fichier que le
chargeur va démarrer (`\silex\kernel.elf`), dans la bannière du noyau
(`silex X.Y.Z` suivi d'une fin de ligne) : trois nombres décimaux de un à
cinq chiffres, rien d'autre (`galet_bootmenu::kernel_version`, fichier lu
comme des octets hostiles, 16 Mio parcourus au plus). Noyau absent,
illisible, sans bannière ou à deux bannières différentes : `Silex` seul.
Jusqu'à 0.3.1 le menu affichait la version de Galet. Depuis 0.10.0, le
fichier n'est lu qu'une fois : gardé du menu au démarrage de Silex, il
est rendu avant le lancement d'un autre système (et relu si Silex est
choisi au retour).

**Journal du noyau retrouvé (`\silex\dmesg.log`).** Contrat de démarrage
11 de Basalte : avant toute autre allocation, Galet réserve 16 pages
(64 Kio) pour le journal du noyau, à la plus basse adresse libre à partir
de 1 Mio — une règle qui ne dépend que de la carte mémoire du
micrologiciel, donc la même adresse d'un démarrage à l'autre sans rien
écrire nulle part (`galet_bootmenu::log_address`). Il y cherche ce que le
démarrage précédent a laissé et le lit comme des octets **hostiles**
(`basalte_boot_info::dmesg::parse` : signature, version, somme de
l'en-tête, bornes de chaque champ, somme du texte) ; rien de ce que la
région contient ne dimensionne une allocation ni ne désigne une adresse.
Intègre, le texte (65 472 octets au plus) est écrit dans
`\silex\dmesg.log` sur le volume de démarrage, l'ancien fichier gardé
sous `\silex\dmesg.old`. Le fichier fermé est ensuite **relu et comparé
octet pour octet** au texte vérifié (depuis 0.4.1) : s'il diffère, s'il
ne se relit pas ou si la mémoire manque pour le relire, il est supprimé
et la ligne `NOT written` le dit — jamais un `dmesg.log` dont le contenu
n'est pas prouvé. Écrit et relu, l'en-tête est effacé. Une ligne le dit,
avant le menu et de nouveau après le choix de Silex :

| Ligne | Sens |
|---|---|
| `dmesg: no previous kernel log` | région réservée, rien à retrouver |
| `dmesg: previous kernel log (N bytes[, M older bytes lost][, PANIC][, reached rest]) written to \silex\dmesg.log` | journal intègre, écrit |
| `dmesg: warning: previous kernel log refused: <raison>` | région corrompue : rien n'est écrit, l'en-tête est effacé |
| `dmesg: warning: previous kernel log (N bytes) NOT written to \silex\dmesg.log: <étape>` | écriture impossible, ou fichier relu différent du journal vérifié (`read back differs, file removed`) : aucun `dmesg.log` faux n'est laissé, le démarrage continue, le journal reste dans la région |
| `dmesg: warning: no memory kept for the kernel log` | aucune région : le noyau s'en passe |

La région est transmise au noyau sous le genre `PreservedLog`, hors de la
projection physique. Aucun de ces cas ne bloque le démarrage.

**Après le choix de Silex : plus aucun silence.** L'écran est effacé et
le chargement s'écrit en clair : après le menu texte, sur la console du
micrologiciel ; après le menu graphique, par Galet lui-même, dans le
tampon d'image (police du menu, à la même échelle), et sur le port série
du micrologiciel s'il en a un, que Galet ait posé le mode ou l'ait trouvé
en place — la console du micrologiciel ne suit pas un mode qu'elle n'a
pas choisi, et la réinitialiser remettrait le sien. Le mode est relu
avant chaque ligne : s'il a changé, ou sans tampon d'image, seul le port
série les reçoit. `Démarrage de Silex...`, puis l'étape
en cours (`boot: screen: 2880x1800 BGR at 0x80000000, native mode of the
panel (EDID), firmware had 800x600` — le mode, l'adresse physique du
tampon d'image transmis au noyau, la raison du choix et, s'il a changé,
le mode qu'avait le micrologiciel ; les raisons : `native mode of the
panel (EDID)`, `largest mode offered (no EDID)`, `largest mode offered
within the panel and 3840x2400`, `firmware mode kept (larger than any
mode the loader may choose)`, `firmware mode kept (text menu, safe
mode)`, `firmware mode kept (no other usable mode)`, `firmware mode kept
(SetMode refused)`, `firmware mode kept (no framebuffer in the chosen
mode)`, `firmware mode kept (SetMode did not give the chosen mode)`,
`firmware mode kept (no way back to it, nothing tried)`, `chosen mode
undone by the firmware`, `left there by the firmware, which did not go
back`, `mode chosen by hand in the menu` —, les lignes `boot: gop`,
`boot: mode` et `boot: menu`, `boot: reading \silex\kernel.elf`,
`boot: loading the kernel (<n> bytes)`, `boot: reading \silex\boot.img`,
`boot: mapping memory`, `boot: memory map: <n> entries, <m> RAM ranges
(limit 256)`, `boot: smbios: …`, `boot: measuring the clock`), et pour finir `boot: leaving
the firmware, starting the kernel` : cette dernière ligne reste à l'écran
après le saut, la suite est écrite par le noyau. En démarrage de
diagnostic, une ligne `boot: cpu: cr0 … cr4 … efer … apic … pat … mtrr …`
donne l'état du processeur laissé par le micrologiciel (`CR0`, `CR4`,
`EFER`, `IA32_APIC_BASE`, `IA32_PAT`, `IA32_MTRR_DEF_TYPE`) : à
photographier quand le noyau ne démarre pas.

**Après la dernière ligne : des jalons de couleur** (depuis 0.4.2). Entre
`starting the kernel` et la première ligne du noyau, le chargeur ne peut
plus rien écrire en clair. Chaque étape franchie laisse donc un pavé de
couleur en bas à droite de l'écran, écrit directement dans le tampon
d'image ; le dernier pavé visible dit où le démarrage s'est arrêté :

| Pavé | Couleur | Étape franchie |
|---|---|---|
| 1 | blanc | dernière ligne écrite (le chargeur sait écrire dans le tampon d'image) |
| 2 | jaune | heure lue (`GetTime` a rendu la main) |
| 3 | orange | services de démarrage quittés (`ExitBootServices` accepté) |
| 4 | rouge | carte mémoire finale et contrat de démarrage écrits |
| 5 | magenta | tables de pages du noyau chargées (`CR3`), pavé peint **par elles** |
| 6 | cyan | noyau entré (peint par le noyau, Basalte 0.7.11 et suivants) |
| 7 | vert | tables du noyau (GDT, IDT) en place |
| 8 | bleu | en diagnostic : écran ouvert par la console du noyau, peint après son texte |

**Au-dessus des jalons : les pavés de la sortie** (depuis 0.4.3). Entre
le jaune et l'orange, le chargeur appelle deux fois le micrologiciel par
tentative (`GetMemoryMap`, puis `ExitBootServices`), quatre tentatives au
plus. Chaque appel est encadré de petits pavés, écrits dans le tampon
d'image sans le micrologiciel, dans une seconde rangée juste au-dessus de
la première : quatre cases par tentative, de gauche à droite.

| Case | Couleur | Ce qu'elle dit |
|---|---|---|
| 1 | blanc | `GetMemoryMap` va être appelé |
| 2 | bleu | `GetMemoryMap` a rendu la carte (magenta : il a rendu une erreur, la tentative s'arrête là) |
| 3 | jaune | `ExitBootServices` va être appelé |
| 4 | rouge | `ExitBootServices` a refusé ; la tentative suivante commence à droite |

Lecture d'un gel : dernière case blanche, le micrologiciel n'est pas
revenu de `GetMemoryMap` ; dernière case jaune, il n'est pas revenu
d'`ExitBootServices` ; seize cases et un bandeau rouge, il a refusé quatre
fois. Le bandeau du refus est écrit **sans la console du micrologiciel**,
qui n'est plus appelée dès la première tentative (la spécification UEFI
ne permet alors plus que ces deux appels).

**Aucun type de mémoire propre au chargeur** (depuis 0.4.3). Jusqu'à la
0.4.2, Galet allouait les pages du noyau et la région du journal préservé
avec des types de la plage réservée aux chargeurs (`0x8000_0000`,
`0x8000_0001`). La spécification UEFI le permet, mais des micrologiciels
du commerce se figent dans `ExitBootServices` devant un tel type, comparé
comme un nombre signé (défaut décrit pour le cœur DXE d'EDK2,
tianocore/edk2 nº 13451 ; même symptôme, « fige sur une machine réelle,
passe sous QEMU », dans rust-osdev/uefi-rs nº 1375). Galet n'alloue plus
qu'en `EfiLoaderData` et reconnaît ses propres régions par leur
**adresse**, tenue dans une table du chargeur
(`galet_bootmenu::split_owned`) : le noyau reçoit la même carte
(`Kernel`, `PreservedLog`), le contrat de démarrage ne change pas. Les
scénarios `handoff-marks` et `exit-retry` exigent qu'aucun descripteur de
la carte finale ne porte un type de `0x7000_0000` ou plus.

Le chargeur **projette le tampon d'image dans les tables du noyau** : des
pages de 2 Mio inscriptibles, non exécutables et **non cachables** (UC,
`PCD` et `PWT`, depuis 0.8.2 : en Write-Back les pavés pouvaient rester
dans le cache du processeur là où aucun MTRR ne couvre l'écran) à partir de
`0xFFFF_FFFE_8000_0000` (le premier pixel à cette adresse plus le reste
de l'adresse physique du tampon modulo 2 Mio), et pose le bit 4 de
`BootInfo::flags` (`BOOT_INFO_SCREEN_MAPPED`, `0x10`). Le noyau peut ainsi
écrire à l'écran dès sa première instruction, sans rien projeter. Rien
n'est projeté ni annoncé sans écran, pour un tampon de plus d'un Gio ou
au-delà des adresses physiques du processeur. Un noyau plus ancien ignore
le bit. Au saut, `CR4.PGE` est effacé le temps de charger `CR3` puis remis
comme le micrologiciel l'avait laissé (le TLB est vidé, traductions
globales comprises), et `rbp` est nul (aucun cadre appelant). La règle des pavés (`galet_gfx::handoff_mark` : côté d'un
trente-deuxième de la hauteur, entre 8 et 64 pixels, huit places collées
au coin bas droit) est la même dans `basalte-boot-info`.

- **Une erreur reste à l'écran, et dit quoi faire** : `boot: error:
  <raison>` (pour qui lit le journal), puis deux phrases en clair — ce
  qui se passe (« Silex n'est pas sur ce disque : le fichier
  \silex\kernel.elf manque. ») et quoi faire (« Que faire : réinstallez
  Silex, ou démarrez depuis la clé d'installation. ») —, puis `Appuyez
  sur une touche pour revenir au menu.` ; une touche ramène au menu, sans
  compte à rebours, l'entrée essayée choisie. Le micrologiciel ne
  reprend plus la main en silence. Sur une console du micrologiciel sans
  accents, les phrases sont écrites sans.
- **Un autre système qui ne démarre pas le dit** (depuis 0.4.4) : sous
  `boot: error: cannot start <entrée>`, le chargeur écrit le dernier appel
  UEFI fait et son code exact (`boot: LoadImage status
  0x800000000000000e`, `boot: StartImage status …` pour un système lancé
  puis revenu avec une erreur) et le chemin donné à `LoadImage`
  (`boot: path …/HD(1)/\EFI\…`, nœuds lus sans confiance). Depuis le menu
  graphique, l'écran passe en texte et ces lignes restent jusqu'à une
  touche (`Appuyez sur une touche pour revenir au menu.`) ; le menu texte les
  laisse au-dessus de lui (scénarios `chainload-fail`,
  `gfx-chainload-fail`).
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
et réduits à l'ASCII imprimable (une lettre accentuée perd son accent,
`œ` donne `oe`, tout autre caractère devient `?` ; une description
faite d'espaces ne nomme rien, le nom de la variable la remplace), tous
présents dans l'atlas ; police, glyphes et palette sont compilés dans le
binaire, aucune police n'est analysée. La mémoire de l'interface vient
d'une **arène prise d'avance** (tampon arrière + 1 Mio, `AllocatePages`)
et rendue avant de lancer un système ; aucune donnée du disque ne
dimensionne une allocation. Un tampon d'image incohérent avec son mode
n'est jamais écrit (`Blt` le remplace) ; Jaspe ne panique pas et rend ses
erreurs, Galet se replie alors en texte.

## Galet et GRUB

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
vérifie) ; aujourd'hui Basalte 0.10.1 (`ceb59d2`), contrat de démarrage
en version 11 (région du journal préservé, drapeau de diagnostic, suite
SMBIOS du `BootInfo` depuis Basalte 0.8.2). Ses scénarios démarrent le **vrai noyau** de Basalte à cette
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
`atlas` (jamais le moteur de polices). Aujourd'hui Jaspe 0.41.5
(`b77533a`), où `jaspe-boot` rend `BootError::Memory` au lieu d'arrêter le
chargeur quand son tampon arrière ne peut pas être alloué : Galet se
replie alors sur le menu texte (`gfx: text menu (no memory for the back
buffer)` dans les constructions de test).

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
ou `pkg-config` (aujourd'hui : 41 crates, aucune).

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
| `cargo xtask check` | `fmt`, `clippy-host`, `test-host`, `no-c` (aucun code C, toutes variantes comprises), `miri-bootmenu`, `miri-gfx`, `miri-heap` (à côté), `clippy-boot`, `clippy-boot-all` (toutes les variantes d'essai ensemble, celles du banc de Basalte comprises), `clippy-testos`, `clippy-testos-all`, `size-boot`, `qemu-test`, `qemu-test-tcg` (les scénarios qui relisent le volume, de nouveau, sans KVM) ; exigée avant chaque commit |
| `cargo xtask test [--jobs <n>] [--slow\|--list\|--volume-tcg\|<scénario>…]` | scénarios QEMU ; `--volume-tcg` : ceux qui relisent le volume après l'exécution, QEMU émulé (TCG) même si KVM est offert |
| `cargo xtask build` / `run` | ESP de démonstration (`menu-default`) dans `target/run/esp`, et sa fenêtre QEMU (menu graphique) |
| `cargo xtask step <étape>` | une seule étape de `check`, avec ses résultats attendus (ce que lance la CI) |
| `cargo xtask no-c` | aucune crate de code C dans les dépendances, hôte et cible UEFI |
| `cargo xtask size` | compile le chargeur de version et affiche sa taille ; échoue au-delà du plafond de **320 Kio** (327 680 octets) |
| `cargo xtask dist` | `target/dist/galet-<version>/BOOTX64.EFI`, compilé sans fonctionnalité de test, sans chemin local, sous le plafond de taille, sur un arbre de travail propre, hors ligne (`cargo fetch --locked` puis compilation sans réseau) |
| `cargo xtask bump <X.Y.Z>` | version dans `Cargo.toml`, `Cargo.lock`, ce README (ligne d'état, tableau Galet / GRUB, « Limites connues ») et le manuel (titre, même tableau) |

`cargo xtask test` lance 63 scénarios QEMU (64 scénarios en tout, dont
1 scénario lent, `watchdog`, lancé par `--slow` ou par son nom), avec
38 variantes compilées du chargeur et de testos.

**Menu graphique** (neuf scénarios, sur la VGA de QEMU) : chaque capture
d'écran (`screendump` du moniteur, machine suspendue le temps de la
prise) est comparée au pixel près au même menu rendu sur l'hôte par
`galet-gfx` à la taille de l'écran capturé — `gfx-default` (menu neuf,
puis une seconde plus tard ; le compte à rebours démarre le **vrai noyau
de Basalte**), `gfx-light` (thème clair), `gfx-blt` (même image posée par
`Blt`), `gfx-keys` (bas, capture, deux fois haut — la seconde boucle
vers la dernière ligne —, deux fois bas — la première boucle vers la
première ligne —, Entrée lance testos, après le retour au mode du
micrologiciel), `gfx-escape` (Échap rend le menu texte, même entrée
choisie, dans le mode du micrologiciel remis : le mode sûr),
`menu-text-fallback` (sans carte graphique : le menu texte, Silex
démarré), `gfx-framebuffer-null` (`selftest-framebuffer-null` : tampon
d'image annoncé à l'adresse nulle, le menu graphique passe par `Blt` au
lieu du menu texte, le noyau démarre sans écran), `gfx-step-fallback`
(`selftest-step-no-arena` : arène refusée après une flèche, le menu
texte vient sans compte à rebours, console effacée), `gfx-return-mode`
(testos `register-return-mode` pose un autre mode puis revient : le mode
du micrologiciel retenu reste celui d'avant le lancement).

**Mode d'écran** (quinze scénarios, et ceux du menu graphique) : sous
QEMU, OVMF offre une liste de modes qui dépend de la mémoire vidéo de la
carte et ne donne pas d'EDID. `gfx-default` exige le plus grand mode de la liste
(`boot: screen: 2560x1600 … largest mode offered (no EDID), firmware had
…`), menu à l'échelle 2 comparé au pixel près ; `mode-small-list` donne
une autre liste (8 Mio de mémoire vidéo : rien au-delà de 1 920 × 1 080,
qui est pris, menu à l'échelle 1) ; `mode-1360` une troisième (4 Mio :
1 360 × 768 est le plus grand) ; `mode-edid` (`selftest-edid` : une
dalle de 1 024 × 768 annoncée par un EDID que le chargeur de test porte
en lui) exige le mode natif de la dalle, ni celui d'OVMF ni le plus
grand ; `mode-console`, `mode-console-diagnostic` et
`mode-console-escape` (`selftest-console-mode` : le mode natif est déjà en
place, et la console texte remet 800 × 600 quand elle est réinitialisée)
exigent que le noyau reçoive le mode natif par les deux entrées de Silex
et, après Échap, que la ligne dise que la console l'a changé ;
`mode-refused` (`selftest-setmode-refused`) exige le mode du
micrologiciel gardé, menu graphique compris, la raison dite et le code
UEFI du refus sur la ligne `boot: mode`, après les meilleurs modes essayés (huit `SetMode` au plus) ;
`mode-refused-escape` (même refus, puis Échap : la ligne de l'écran
garde la raison du refus, pas « text menu, safe mode ») ;
`mode-refused-chainload` (même refus, puis l'autre système lancé du
menu graphique : la console est effacée avant son lancement, même sans
mode à remettre) ;
`mode-refused-once` (`selftest-setmode-refused-once` : le premier
`SetMode` seul est refusé) exige que le meilleur des modes restants soit
pris (2 560 × 1 440) et que la ligne `boot: mode` dise les deux
demandes ; `mode-tiny-list` (2 Mio de mémoire vidéo : OVMF démarre en
800 × 600 et n'offre rien au-delà de 832 × 624) exige ce mode et la
ligne `boot: gop: nothing above 832x624 is offered: look at the firmware
setup (CSM or legacy boot off)` ; `mode-report` choisit « Silex —
diagnostic » dans le menu graphique et exige le rapport de l'écran (les
deux poignées GOP d'OVMF, la carte et sa console sans chemin de
périphérique, leurs modes, toutes les tailles offertes, l'EDID absent, le
mode demandé, `SetMode ok`, le mode qu'avait le micrologiciel, la ligne
`boot: choix:`) puis la
pause, rompue par une touche ; `mode-step`
(→, →, ←, →, Entrée : l'écran passe par 1 280 × 800 et 640 × 480, Silex
démarre en 640 × 480, `mode chosen by hand in the menu`) ;
`mode-step-refused` (`selftest-setmode-refused` : choix manuel refusé,
écran inchangé, code du refus dit) ; `mode-two-cards` (une VGA à 8 Mio
puis une `bochs-display` : trois poignées GOP, la première n'offre que
1 920 × 1 080, la seconde carte est prise, 2 560 × 1 600) ;
`gfx-no-memory` exige que Silex reçoive le mode choisi quand le menu
graphique n'a manqué que de mémoire ;
`handoff-marks` exige à la capture les lignes du démarrage écrites par
le chargeur dans le mode qu'il a posé. Rien de cela n'est prouvé sur
matériel réel. Les constructions de test écrivent sur le port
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

**Menu texte** (les autres, sans carte graphique : `-vga none`, donc
sans GOP, le menu texte est lu sur la série) : menu et compte à rebours,
flèches, touches frappées trop tôt, chaînage vers testos (formes courte,
complète et réduite au fichier, sans options, volume déconnecté), retour
au menu, lancement manqué, `BootOrder` de plus de 128 entrées, entrées de
Silex cachées, plus de sept systèmes, Silex seul (`silex-alone`), l'entrée
de diagnostic (`diagnostic` : le drapeau lu dans le `BootInfo`), le
journal préservé (`dmesg-recovered`, `dmesg-rotated`, `dmesg-corrupt`,
`dmesg-unverified` — un octet du fichier faussé avant sa relecture, le
fichier est supprimé et le refus dit ; `dmesg-undeletable` — la
suppression refusée par le volume, ni `dmesg.old` ni `dmesg.log` ne sont
réécrits par-dessus : deux démarrages enchaînés par un
redémarrage à chaud, sur une **image FAT** écrite et relue par le banc,
voir plus bas), et les refus du chargeur (noyau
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
Depuis 0.11.0, trois machines tournent en même temps : les lints (avec le
sysroot de Miri gardé en cache, et un cache de compilation repris du
dernier verrou, `restore-keys`), la suite QEMU suivie de `dist`, et le
scénario lent seul ; sans KVM, `qemu-test-tcg` n'est pas relancé
(`qemu-test` a déjà émulé ces scénarios). Les essais des en-têtes ELF de
`xtask` se servent d'un ELF synthétique de 208 octets au lieu de cloner et
compiler Basalte.

**Après le menu** (six scénarios) : `error-screen` (en mode graphique,
l'erreur s'écrit, reste, une touche ramène au menu graphique sans compte
à rebours), `panic-shown` et `panic-late` (panique voulue avant et après
la sortie des services de démarrage : la capture d'écran doit porter le
bandeau rouge et son texte), `exit-refused` (clé faussée à chaque
tentative : quatre refus, bandeau écrit sans la console du micrologiciel,
les seize petits pavés des quatre tentatives à la capture, aucun
redémarrage), `exit-retry` (deux refus puis la sortie acceptée : le noyau
démarre ; aucun type de mémoire propre au chargeur dans la carte finale),
`handoff-marks` (le chargeur s'arrête juste avant le saut, tables du
noyau chargées : la capture doit porter ses cinq pavés, chacun plein de
sa couleur, les trois petits pavés d'une sortie acceptée du premier coup,
aucun type de mémoire propre au chargeur dans la carte finale, et le
contrat annoncer la fenêtre du tampon d'image et le point d'entrée
SMBIOS, `boot: flags 0x34`).

**SMBIOS** (trois scénarios, sans carte graphique) : `smbios` exige la
chaîne entière avec le point d'entrée SMBIOS sur 32 bits, demandé à QEMU
(`-machine smbios-entry-point-type=32`, SMBIOS 2.8, ancre `_SM_` ; le
défaut de QEMU change d'une version à l'autre, aucun scénario n'en
dépend) — `boot: smbios: version 2.8 (_SM_ entry point),
handed to the kernel`, `boot: flags 0x24`, puis, du noyau, `smbios:
version 2.8, <n> bytes of structures` et `smbios: copied for init` ;
`smbios-3` la même avec le point d'entrée SMBIOS 3 sur 64 bits
(`-machine smbios-entry-point-type=64`, ancre `_SM3_`) ;
`smbios-unreadable` (`selftest-smbios-unreadable`, même point d'entrée
sur 32 bits : la carte mémoire
donnée pour ne rien permettre) exige qu'aucun point d'entrée ne soit lu
ni transmis (`… refused (not in firmware memory), nothing handed to the
kernel`, `boot: flags 0x4`, et du noyau `smbios: not given by the
loader`). Les sommes fausses et les longueurs absurdes ne sont éprouvées
que sur l'hôte, avec de faux points d'entrée. Les six scénarios de
refus du noyau (`corrupt-kernel`, `lowhalf-segment`, `wx-segment`,
`la57`, `no-nx`, `outside-physmap`) attendent l'invite, envoient une
touche et exigent le retour du menu. `gfx-blt` donne le mode pour
`PixelBltOnly` : menu posé par `Blt`, avertissement « no screen for the
kernel », le noyau démarre sans écran. `gfx-no-memory` réduit l'arène du
menu : `jaspe-boot` refuse son tampon arrière, le menu texte prend la
suite et Silex démarre.

## Limites connues (0.11.2)

- **Rien n'a été essayé sur matériel réel depuis la 0.6.0.** Le dernier
  essai, sur un portable du commerce, portait sur la 0.6.0 : Silex y
  démarre jusqu'au bureau, en 800 × 600. Les versions 0.7.0 (SMBIOS),
  0.7.1 et 0.8.0 (choix du mode d'écran revu, habillage du menu, phrases
  d'erreur) n'ont tourné que sous QEMU, avec OVMF. Tout ce que cette
  page dit d'elles est prouvé là, ou par des essais de l'hôte, et nulle
  part ailleurs. Les corrections de la 0.8.2 pour le matériel réel
  (fenêtre de l'écran non cachable, `CR4.PGE` au saut, suppression
  refusée par le volume) ne s'y voient pas : OVMF couvre l'écran par un
  MTRR, démarre avec `CR4.PGE` nul (`cr4 0x668`) et supprime toujours ;
  seule la fenêtre non cachable est relue sous QEMU, dans les tables.
  Celles de la 0.9.0 (tampon d'image nul ou mal aligné pris pour
  `PixelBltOnly`, EDID cherché sur toutes les poignées, sortie retenue
  retrouvée par sa poignée, seconde carte déjà au bon mode tenue par
  Galet, `rdmsr` gardés par `CPUID`, protocole `LoadedImage` ouvert sans
  exclusivité) sont, hormis le tampon nul simulé par
  `selftest-framebuffer-null`, hors de portée de QEMU : OVMF n'a qu'un
  EDID absent, des poignées stables, des tampons alignés et un processeur
  qui déclare APIC, PAT et MTRR.
- **Le gel de la 0.4.2 ne s'est plus produit, sa cause n'est pas
  isolée.** Sur ce portable, la 0.4.2 s'arrêtait au pavé jaune : le
  micrologiciel ne revenait pas de `GetMemoryMap` ou
  d'`ExitBootServices`. La 0.4.3 a retiré la cause la plus probable à la
  lecture (les types de mémoire propres au chargeur), et le noyau y
  démarre en entier depuis la 0.4.4 ; aucun essai n'a remis ces types
  pour prouver que c'était bien eux.

- **Journal préservé, au mieux.** La région est de la mémoire vive : elle
  ne survit ni à une coupure d'alimentation ni à un micrologiciel qui
  réécrit ou teste la mémoire au redémarrage. Sous QEMU (OVMF) elle
  survit à un redémarrage à chaud ; **sur aucune machine réelle ce n'est
  éprouvé**. Son adresse ne dépend que de la carte mémoire : si le
  micrologiciel présente une autre mémoire libre basse au démarrage
  suivant, le journal n'est pas retrouvé (`dmesg: no previous kernel
  log`), jamais lu de travers. Un volume de démarrage en lecture seule
  donne `dmesg: warning: … NOT written` et le démarrage continue.
- **Le disque FAT que QEMU tire d'un dossier (`fat:rw:`, vvfat) ment à
  l'hôte sur ce que l'invité écrit.** Avec l'OVMF d'Ubuntu 24.04 (celui
  de la CI), le `dmesg.log` créé par le chargeur recevait sur l'hôte les
  55 premiers octets de la dernière grappe de `boot.img`, alors que
  l'invité relisait le bon contenu et qu'une image FAT réelle le portait
  (défaut de la CI de la 0.4.0, reproduit en local avec QEMU 11.1 ;
  l'OVMF d'Arch n'y tombe pas). Depuis 0.4.1 les scénarios qui relisent le
  volume démarrent sur une image FAT de 64 Mio sans table de partitions
  (`xtask/src/fatimg.rs`, crate `fatfs`, Rust seul) et y relisent les
  fichiers, remplacés compris ; les autres scénarios, qui n'écrivent
  rien, gardent le dossier.
- La relecture de `dmesg.log` passe par le pilote FAT du micrologiciel :
  elle prouve ce que le micrologiciel rend du volume, pas ce que le
  support a gravé (un cache du pilote peut répondre).
- Le scénario `diagnostic` prouve le drapeau transmis ; le redémarrage du
  noyau en diagnostic n'est pas exigé par le banc : il a été vu à la main
  avec le noyau 0.6.22.
- **SMBIOS non éprouvé sur matériel réel.** Le point d'entrée n'est
  transmis que s'il tient dans une région que le micrologiciel garde pour
  ses données (services d'exécution, ACPI, mémoire réservée du
  micrologiciel selon la traduction de `basalte_boot_info`) : sur une
  machine qui le range ailleurs, rien n'est transmis et la ligne `boot:
  smbios:` le dit. Qu'un noyau antérieur à Basalte 0.8.2 démarre avec le
  drapeau posé n'est pas rejoué par le banc (il n'a qu'un noyau, le
  0.10.1) : cela tient à ce qu'un tel noyau ne lit ni le bit 5 ni les
  octets qui suivent le `BootInfo`.

- Sur matériel réel, seul le chemin qui réussit a été vu (menu, étapes,
  passage au noyau, bureau) : l'écran d'erreur, le bandeau d'une panique
  et le refus de sortie ne sont prouvés que sous QEMU (OVMF). Un
  micrologiciel qui arrête ses services au premier refus
  d'`ExitBootServices` ne laisse que le bandeau, pas la ligne de console ;
  sans tampon d'image (`PixelBltOnly`, pas de GOP), il n'y a pas de
  bandeau, seulement la console.
- **Deux langues à l'écran.** Le menu graphique, son habillage, la
  première ligne (`Démarrage de Silex...`), le bandeau d'une panique,
  les deux phrases d'une erreur de chargement et l'invite qui les suit
  sont en français (sans accents si la console du micrologiciel ne les a
  pas). **Le menu texte et toutes les lignes `boot:` sont en anglais**,
  y compris le rapport de l'écran et son invite en diagnostic : ce sont
  celles que le banc et les rapports lisent. **Tranché en 0.10.0, gardé
  ainsi** : ce qui s'adresse à la personne devant l'écran est en
  français, ce qui sert au diagnostic (lignes `boot:`, menu texte de
  secours, qui doit s'écrire sur n'importe quelle console, même sans
  accents ni police) reste en anglais ASCII.
- Lancer un autre système depuis le menu a échoué sur ce portable avant
  la 0.4.3, qui en a retiré la cause la plus probable ; rien ici
  n'établit que l'essai ait été refait depuis.
- Après une erreur, le chargeur ne rend plus la main au micrologiciel :
  l'option de démarrage suivante n'est plus essayée d'elle-même, il faut
  la choisir dans le menu.

- **Choix du mode d'écran non éprouvé sur matériel réel.** Sous QEMU,
  OVMF ne donne pas d'EDID : le chemin de l'EDID n'est éprouvé qu'avec
  un EDID que le chargeur de test porte en lui, et la lecture des
  protocoles EDID d'un vrai micrologiciel ne l'est pas. Sans EDID, le
  plus grand mode offert n'est pas forcément celui de la dalle. Un écran
  noir ou illisible se rattrape par Échap (mode sûr), à l'aveugle.
- **Un mode changé après la dernière vérification n'est pas vu.** Galet
  relit le mode après sa dernière ligne, juste avant de quitter le
  micrologiciel : il le repose s'il a changé, sinon transmet celui qui est
  en place (ou aucun écran si les tables du noyau ne le couvrent pas).
  Reste, sans remède, ce que ferait le micrologiciel pendant sa propre
  sortie (`GetMemoryMap`, `ExitBootServices` et leurs notifications) :
  l'écran ne peut plus être relu ensuite. Et
  un micrologiciel dont la description de l'écran est figée ou fausse ne
  peut être que soupçonné : après deux `SetMode` sans effet visible, Galet
  redemande le mode du départ et s'en tient là (les flèches du menu
  permettent d'en essayer d'autres).
- **800 × 600 sur un portable du commerce, avec la 0.5.0 comme avec la
  0.6.0, revu avec la 0.11.0, puis avec la 0.11.1.** L'essai de la 0.11.1
  montre le menu en 1 920 × 1 200, mode où le micrologiciel démarre, et
  Silex en 800 × 600 : n'ayant pas eu de mode à poser, Galet rendait
  l'écran à la console texte du micrologiciel, et l'effaçait par elle. La
  0.11.2 ne la rappelle plus après le menu graphique ; que ce soit cet
  effacement qui change le mode de cette machine est déduit du rapport et
  reproduit sous QEMU, pas encore confirmé par un essai. La
  0.11.1 corrige quatre chemins du code qui y mènent, reproduits à l'hôte
  sur un micrologiciel simulé (mode courant décrit autrement que dans la
  liste, tampon annoncé sans le bord des lignes, `SetMode` accepté sans
  effet, petit mode aux proportions de la dalle préféré à un grand). Elle
  garde l'écran du micrologiciel si celui-ci ne sait pas y revenir ; un micrologiciel qui annonce
  toujours le tampon de son premier mode garde celui-ci, et la ligne le
  dit : Galet n'écrit jamais hors du tampon annoncé. La 0.8.0 pare les causes que le
  banc ne couvrait pas — plafond relevé à 3 840 × 2 400, mode du
  micrologiciel jamais réduit, autre mode essayé après un refus de
  `SetMode`, EDID d'une autre sortie qui ne borne plus rien — et dit
  celle contre laquelle elle ne peut rien (un micrologiciel qui n'offre
  que de petits modes : scénario `mode-tiny-list`). Aucune de ces
  parades n'a encore tourné sur cette machine : seule la photo de
  l'écran de « Silex — diagnostic » dira laquelle joue. Les pixels
  `PixelBitMask` autres que RGB et BGR sur huit bits restent refusés (le
  contrat de démarrage ne sait pas les dire au noyau). Plusieurs
  poignées GOP, le choix manuel, le rapport, l'habillage du menu et les
  phrases d'erreur ne sont éprouvés que sous QEMU ; un EDID lu sur une
  autre sortie, un mode du micrologiciel plus grand que le mode retenu
  et le mode en paysage préféré ne le sont que par des essais de l'hôte.
- **Le panneau du menu a une taille fixe.** Le panneau lui-même (titre,
  entrées, compte à rebours) est dessiné par `jaspe-boot`, large de 520
  pixels avant agrandissement : sur un écran de 1 920 × 1 080, où
  l'échelle reste 1, il est petit au milieu de l'écran, et Galet n'y
  change rien. L'habillage est écrit autour, à la même échelle.
- Les scénarios sous KVM passent `kernel-irqchip=split` à QEMU : sur
  certains hôtes, KVM ne réveille pas un processeur virtuel endormi dans
  le menu avec le contrôleur d'interruptions du noyau seul.
- L'échelle du menu et du texte est entière et ne dépend que de la
  taille de l'écran en pixels (2 à partir de 1 200 lignes), pas de sa
  taille physique : l'agrandissement répète les pixels, sans lissage.
- Dans le mode posé par Galet, les lignes du démarrage ne passent plus
  par la console du micrologiciel : une console redirigée par le
  micrologiciel ailleurs que sur son port série
  (`EFI_SERIAL_IO_PROTOCOL`) ne les reçoit pas.
- Aucun mode de plus de 3 840 × 2 400 n'est choisi ; si le micrologiciel
  était déjà dans un mode plus grand, ou n'offre rien d'autre, son mode
  est gardé, et un écran qui, réduit par l'échelle, dépasse encore
  2 048 pixels de côté a le menu texte.
- Le menu graphique n'a pas les touches `1` à `9` du menu texte, ni de
  ligne pour les messages (lancement manqué, entrées trop grandes ou en
  trop) : ils passent par la console texte avant que le menu soit
  redessiné en entier.
- Le titre et l'aide du panneau sont ceux de `jaspe-boot`, fixes : son
  aide dit « Échap : console » là où l'habillage dit « menu texte (mode
  sûr) », et ne parle pas des flèches gauche et droite.
- Thème choisi à la construction seulement. Le menu graphique a été vu
  sur un portable réel sans son habillage (jusqu'à la 0.6.0) ; les captures
  comparées viennent de QEMU (OVMF, VGA standard en BGR).
- Les scénarios graphiques démarrent une construction de test : elle ne
  diffère du chargeur de version que par les lignes `gfx: …` de la trace.

## Licence

MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`) ; les
glyphes pré-rendus de la police Atkinson Hyperlegible Next embarqués dans
le binaire restent sous SIL OFL 1.1 (`OFL-AtkinsonHyperlegibleNext.txt`) ;
l'icône « autre système » d'IconPark reste sous Apache-2.0
(`LICENSE-ICONPARK`, `NOTICE-ICONPARK`).
