# Journal des modifications

## Unreleased

* **Plus de faux « pas assez de mémoire vive libre » sous Linux :** un modèle était arrêté pendant son chargement quand
  un autre programme attendait de la mémoire, même avec beaucoup de mémoire libre. Mimvox n’arrête désormais un modèle
  que lorsque Mimvox lui-même attend de la mémoire.
* **Qwen3-TTS, un modèle vocal de plus :** il clone votre voix dans dix langues (allemand, anglais, espagnol, français,
  italien, japonais, coréen, portugais, russe et chinois) et, dans Créer, il invente de nouvelles voix à partir de vos
  propres mots. Si dots.tts est installé aussi, ces voix parlent les 70 langues. Il fonctionne en mode commercial. Il
  s'installe dans **Réglages** > **Modules**.
* **Moins de sections dans les Réglages :** **Vérifier un fichier** se trouve maintenant dans **Licence commerciale**,
  et le dossier de données dans **Général**.
* **Style ne montre que ce qui agit :** Expressivité et Qualité n'apparaissent plus pour un modèle vocal qui ne les
  utilise pas.
* **Les résultats peuvent attendre la lecture :** désactivez **Lire les résultats dès leur création** dans
  **Réglages** > **Général**, et Parler et Créer produisent les résultats en silence ; ils attendent que vous cliquiez
  sur « Lecture ».
* **Créer lit jusqu’à 30 secondes :** dans un texte plus long, la voix changeait et les modèles ajoutaient leurs propres
  sons. Créer demande désormais un texte plus court ; Parler lit les textes longs avec la voix que vous gardez.
* **Créer avec dots.tts lit jusqu’à 12 secondes :** dans un texte plus long, dots.tts s’arrêtait souvent avant la fin.
  Là où dots.tts lit la langue, Créer demande désormais un texte de 12 secondes de parole au plus.
* **Linux sur ARM64 :** un AppImage et un .deb pour les ordinateurs ARM 64 bits, comme les cartes ARM et les serveurs.
  Mimvox y tourne sur le processeur ; avec une carte NVIDIA, l'installation met la version CUDA de PyTorch pour ARM,
  testée sur une NVIDIA GB10 : parole, traduction et entraînement de voix.
* **RX 6700, 6600 et 6500 sous Linux :** ces cartes exécutent désormais les modèles sur la carte graphique ; la version
  Linux de PyTorch ne contient du code que pour la puce des RX 6800 et 6900, que les autres cartes RX 6000 exécutent
  aussi. Pas encore testé sur une telle carte.
* **Sous-titres dans les vidéos faites avec Docker :** il manquait à l'image Docker des polices et une bibliothèque
  système : une vidéo doublée sortait sans sous-titres à l'écran, et l'export d'une vidéo avec sous-titres échouait. Les
  deux fonctionnent maintenant.
* **Les marques d'accent tonique en ukrainien et en russe avec ZONOS3-Mini :** une marque d'accent (un + devant la
  voyelle accentuée ou un accent aigu) parvenait à ZONOS3-Mini sous forme de majuscule, qu'il ignorait souvent. Elle lui
  parvient désormais sous forme d'accent aigu après la voyelle, qu'il suit plus souvent.
* **La lecture reprend après un changement de périphérique audio:** si la sortie audio disparaissait pendant qu'une
  piste était en pause (l'ordinateur se mettait en veille, le casque était débranché), Lecture et la barre d'espace dans
  la barre du lecteur ne faisaient rien. Le lecteur rouvre maintenant la sortie et reprend au même endroit.
* **Un appui long sur Espace compte une seule fois :** garder Espace enfoncé démarrait et arrêtait sans cesse
  l'enregistrement, qui pouvait donc être arrêté pendant votre lecture, et le lecteur alternait sans fin entre lecture
  et pause.
* **Sans bruit correspond à la bonne prise :** si une partie était réenregistrée pendant que la prise précédente était
  encore analysée, **Sans bruit** pouvait lire la mauvaise prise.
* **Commerce est un seul interrupteur :** il se trouve maintenant dans la barre en haut de la fenêtre et il est bleu
  quand le mode commercial est activé. Les onglets sont au milieu de la fenêtre et n'affichent que leurs icônes quand
  elle est étroite.
* **La langue est dans les réglages :** choisissez la langue de l'application dans **Réglages** > **Général**. Dans la
  barre du haut, les réglages et la voix partagent maintenant un bouton.
* **Plein écran :** F11 affiche Mimvox sur tout l'écran, et F11 de nouveau revient en arrière. Sur un Mac, c'est
  Control+Command+F.
* **L’ordinateur reste éveillé pendant la synthèse vocale, la lecture d’un livre ou l’entraînement d’une voix :** le
  travail n’est plus interrompu par la mise en veille ; l’écran peut s’éteindre. Un interrupteur dans les Réglages le
  désactive.
* **Lecture auto à côté de Générer :** l’interrupteur **Lire les résultats dès leur création** des Réglages est
  désormais aussi à côté de Générer dans Parler, sous le nom **Lecture auto : activée / désactivée**. Activez-le pendant
  la génération, et la parole est lue depuis le début, après ce qui est déjà en cours de lecture. Quand il est activé,
  le réglage du volume apparaît désormais avant les premiers mots.
* **Se déplacer dans la parole pendant qu’elle est générée :** la barre du lecteur a désormais son curseur aussi pendant
  la génération d’un texte. Cliquez ou faites glisser dans la partie déjà prête pour la réécouter ou avancer ; avant, il
  fallait attendre que tout le texte soit prêt.
* **Une file d’attente dans Parler :** Générer ajoute désormais votre texte à une file d’attente, même pendant la
  génération d’un autre. Mimvox génère les textes l’un après l’autre. La file est conservée après un redémarrage, et un
  texte qui échoue n’arrête pas les autres. Le nouvel onglet File montre le texte en cours de génération, ceux qui
  attendent et ceux qui sont terminés, qui restent dans la liste après un redémarrage. Vous pouvez y suspendre la file,
  retirer des textes en attente et réessayer ceux qui ont échoué ou ont été arrêtés. Le lecteur suit la file comme une
  playlist, et la file ne coupe jamais un de ses propres textes en cours de lecture ; dans l’onglet File, vous pouvez
  écouter tout texte qui a déjà du son. Une fois le lecteur mis en pause ou fermé, rien ne démarre tout seul tant que
  vous n’appuyez pas sur lecture, n’activez pas la lecture auto une fois le lecteur fermé ou n’ajoutez ni ne réessayez
  un texte alors qu’aucun autre n’attend ni n’est en cours de génération.
* **Modifier un texte déjà dans la file :** chaque ligne de l’onglet File indique son modèle vocal, et un texte qui
  attend, a échoué ou a été arrêté peut y en recevoir un autre. **Générer ensuite** place un texte en attente en
  premier, un clic sur un texte l’affiche en entier, et **Ouvrir dans « Parler »** le ramène dans Parler avec ses
  réglages.
* **Plus d’actions pour les textes terminés et en échec de la file :** **Générer à nouveau avec…** génère encore une
  fois un texte terminé avec le modèle que vous choisissez, et les lignes terminées ont **Exporter sous…** et **Afficher
  dans le dossier**. **Réessayer les échecs** remet tous les textes en échec dans la file en une fois.
* **Ce qu’il reste dans la file :** l’onglet File indique combien de textes attendent et, dès que Mimvox connaît la
  vitesse de leurs modèles sur votre ordinateur, combien de temps ils prendront environ.
* **Un modèle qui ne tient pas en mémoire n’arrête pas les autres textes :** le texte échoue et indique la raison, et le
  suivant commence. Si tous les autres textes en attente ont besoin du même modèle, la file se met plutôt en pause et
  dit pourquoi, pour qu’ils n’échouent pas l’un après l’autre. Elle repart quand vous appuyez sur **Reprendre**, retirez
  ce texte ou lui donnez un autre modèle.
* **Des livres dans la file :** un livre lu sur votre ordinateur est désormais lui aussi dans la file. Pendant qu’autre
  chose est en cours de génération, le bouton du livre devient **Ajouter à la file**, et le livre est lu quand son tour
  vient, avec les chapitres, la voix et les réglages du moment de l’ajout. L’onglet File montre le chapitre et le temps
  restant de chaque livre ; vous pouvez y mettre le livre en pause, le reprendre, l’annuler ou l’ouvrir. Un livre en
  pause laisse passer l’élément suivant.
* **Les tâches de « Montage » et l’entraînement des voix dans la file :** chaque tâche de « Montage » peut désormais
  attendre son tour : doublage, conversion de voix, texte redit, sous-titres, transcription, séparation en pistes et
  export depuis Studio. Pendant qu’autre chose est en cours de génération, le bouton devient **Ajouter à la file**, et
  vous pouvez ouvrir le fichier suivant aussitôt. Quand une transcription ou une traduction est prête à relire, sa ligne
  dans l’onglet File l’ouvre dans « Montage ». L’entraînement d’une voix peut lui aussi attendre dans la file, une voix
  après l’autre, et se mettre en pause ou reprendre depuis sa ligne. Les nouvelles voix de « Créer », la recherche des
  locuteurs d’un livre, les nouvelles voix de ses rôles et les chapitres à relire attendent aussi dans la file. Une
  tâche interrompue par la fermeture de l’application ne redémarre pas toute seule : elle attend dans la file jusqu’à
  ce que vous appuyiez sur **Réessayer**.
* **Les voix de Créer ne sonnent plus étouffées :** dans 39 des langues que lit dots.tts, une voix créée prenait le son
  étouffé, « comme dans un tuyau », de l’enregistrement du locuteur natif dont elle apprend la prononciation. 48 de ces
  enregistrements sont remplacés par des enregistrements clairs.
* **Des phrases entières en japonais, coréen et chinois avec ZONOS3-Mini:** avec une voix qui parle lentement,
  ZONOS3-Mini s’arrêtait au milieu d’une phrase. Il laisse maintenant plus de temps à chaque caractère de ces langues.
* **Les textes longs jusqu’au bout en japonais, coréen et chinois avec dots.tts :** avec une voix qui parle lentement,
  dots.tts s’arrêtait avant la fin d’un texte long. Il laisse maintenant plus de temps à chaque caractère de ces
  langues.
* **Montants dans un texte anglais :** 1,250 dollars était lu comme une année (« twelve fifty dollars »). Un nombre avec
  une virgule des milliers, ou suivi d’une devise ou d’une unité, est désormais lu comme un montant ; les années restent
  lues comme des années.
* **Créer un extrait fonctionne du premier coup et peut être annulé :** le modèle qui lit la phrase du locuteur natif
  restait sur la carte graphique pendant le chargement de dots.tts, si bien que le premier essai manquait souvent de
  mémoire ; il libère désormais la carte d'abord. **Annuler** arrête un extrait en cours de création, et une fois
  l'extrait prêt, Parler indique que la voix a été créée, et non enregistrée.
* **Les voix créées sans leur accent dans d'autres langues:** une voix fabriquée dans Créer portait l'accent de sa
  langue dans toutes les autres, et Parler proposait d'enregistrer un extrait dans cette langue, ce que personne ne peut
  faire pour une telle voix. Parler et **Ajouter une langue** de la voix proposent maintenant **Créer un extrait** :
  dots.tts lit un court extrait dans cette langue avec la même voix et la prononciation d'un locuteur natif, et la
  synthèse dans cette langue l'utilise désormais.
* **Série GTX 10 :** des cartes comme les GTX 1060, 1070 et 1080 exécutent désormais les modèles sur la carte graphique.
  L'installation leur met la version de PyTorch pour CUDA 12.6, la plus récente qui a encore du code pour ces cartes, et
  un Mimvox installé demande de relancer l'installation sur une telle carte. Testé sur une GTX 1080 sous Linux : parole,
  traduction et entraînement de voix.
* **Studio, un nouveau mode dans Montage :** il sépare un enregistrement en pistes : une par personne qui parle, une
  pour la musique et une pour les autres sons. Vous pouvez couper le son d'une piste ou la supprimer, en retirer une
  partie, annuler, y placer votre propre audio et le déplacer sur la ligne de temps. Le mix se lit depuis n'importe quel
  endroit et s'exporte en audio ou, pour une vidéo, avec l'image d'origine. Le chant reste avec la musique. Il n'est pas
  encore disponible en mode commercial. Installez **Voix, musique et effets** dans **Réglages** > **Modules**.
* **Normox écrit les nombres en toutes lettres :** Parler a un panneau **Normox** pour les nombres, les dates, les
  unités et les abréviations. **Remplacer** les écrit en toutes lettres, sous la forme que demande la phrase.
  **Surligner** laisse le texte tel quel, et la voix dit les mots. Cela s'applique à tout le texte, à une partie
  sélectionnée ou automatiquement pendant la saisie. Cliquez sur un endroit modifié pour choisir une autre lecture ou
  le rétablir ; l'annulation fonctionne aussi. Livre et Montage ont un interrupteur **Normox**. Il fonctionne en 16
  langues, reste désactivé tant que vous ne l'utilisez pas et n'apparaît pas pour les autres langues. La première
  utilisation télécharge ses modèles (27 Mo), et Mimvox les tient à jour.
* **Choisissez comment lire les nombres incertains d'un livre :** avec **Normox** activé, Livre montre les passages dont
  Normox n'est pas sûr. Choisissez une autre lecture ou saisissez la vôtre avant la lecture du livre. Le texte du livre
  garde ses chiffres.
* **Voix d'homme ou de femme au moment de générer:** dans Livre, **Générer** à côté d'un rôle demande maintenant
  **Auto**, **Masculin** ou **Féminin** ; le sélecteur devant la voix a disparu. Une voix de femme pour les hommes, ou
  d'homme pour les femmes, affiche un avertissement.
* **D'autres ordinateurs peuvent aider :** Mimvox sur un autre ordinateur, ou une deuxième carte graphique dans
  celui-ci, peut créer de la parole pour celui-ci : un livre, un doublage ou un long texte est ainsi créé sur plusieurs
  à la fois. Sur l'autre ordinateur, activez **Aider un autre Mimvox**, puis collez ici l'adresse affichée, dans
  **Réglages** > **Autres ordinateurs**. Les textes et l'extrait de la voix lui sont envoyés par une connexion chiffrée.
  S'il disparaît, le travail continue ici. Les deux ordinateurs signalent quand un pare-feu peut gêner. Pour utiliser
  d'autres ordinateurs, celui-ci a besoin de la licence commerciale : une seule suffit pour autant d'ordinateurs que
  vous voulez, et ceux qui aident n'en ont pas besoin. Une deuxième carte graphique n'a pas besoin de licence.
* **L'aide d'un ordinateur sans écran :** `mimvox-server receive` fait la même chose sur un serveur, tout comme l'image
  Docker.
* **Un modèle qui n'a pas démarré n'est plus dit non installé:** quand OmniVoice était installé mais ne se chargeait
  pas, Mimvox disait qu'il n'était pas installé. Il dit maintenant que le modèle n'a pas démarré.
* **La voix reprend après une pause ou une annulation précoce :** **Pause** ou **Annuler** dans les premières secondes
  de la recherche de qui parle dans un livre laissait la voix en pause jusqu'au redémarrage de Mimvox, et les textes de
  la file attendaient. Les modèles vocaux se rechargent maintenant.
* **Trouver qui parle ne gêne plus l'entraînement d'une voix :** dans Livre, **Trouver qui parle** chargeait pendant
  l'entraînement d'une voix son modèle, puis les modèles vocaux, sur la carte graphique déjà occupée, et l'entraînement
  pouvait manquer de mémoire. Livre dit maintenant que la voix est en pause pendant l'entraînement, et demande de
  réessayer tant que les modèles vocaux se chargent ; les locuteurs déjà trouvés sont conservés.
* **Annuler juste après le lancement arrête vraiment l'entraînement :** quand vous appuyiez sur **Annuler** dans les
  premiers instants après **Lancer l'entraînement**, **Entraîner** affichait l'entraînement comme arrêté, mais il
  continuait sans se voir : la carte graphique restait occupée et la file attendait. L'entraînement s'arrête désormais.
* **La voix reprend après une pause ou une annulation juste après la recherche :** **Pause** ou **Annuler** juste après
  que Mimvox avait trouvé qui parle dans un livre, pendant que les modèles vocaux se rechargeaient, laissait la voix
  arrêtée jusqu'au redémarrage de Mimvox. Les modèles finissent maintenant de se charger, et la pause et l'annulation
  prennent effet aussitôt.
* **Les chapitres lus plus tard gardent l'ordre du livre :** quand un livre était commencé avec des chapitres non
  cochés, lus ensuite, le M4B pouvait avoir ses chapitres dans le mauvais ordre, et un chapitre lu plus tard pouvait
  remplacer le fichier d'un autre portant le même titre. Le fichier d'un chapitre porte maintenant dès le début son
  numéro dans le livre : un livre des chapitres 3 et 5 a les fichiers 03 et 05. Un livre plus ancien retrouve le bon
  ordre quand vous le continuez ou relisez un de ses chapitres, si sa liste de chapitres est restée telle quelle. Ses
  fichiers gardent leurs noms. Si vous retirez des chapitres de la liste, ou si deux chapitres ont le même texte, les
  chapitres lus plus tard peuvent encore être à la mauvaise place, mais aucun fichier de chapitre n'est remplacé. Si un
  chapitre d'un livre plus ancien fait entendre le texte d'un autre, appuyez sur ↻ à côté pour le relire.

## 0.13.3

* **Les marques d'accent tonique en russe arrivent jusqu'à Chatterbox :** Chatterbox lit toutes les lettres en
  minuscules, et une marque d'accent (un + devant la voyelle accentuée ou un accent aigu) lui parvenait sous forme de
  majuscule, donc se perdait. Elle lui parvient désormais sous forme d'accent aigu après la voyelle.
* **Une lettre collée à un nombre :** en ukrainien, en russe et en biélorusse, une majuscule collée à un nombre (classe
  5А, maison 12А, Ту-154А) se fondait dans le nombre et était lue comme une voyelle accentuée. Elle est désormais lue
  séparément : п'ять А.
* **Les marques d'accent tonique fonctionnent à plus d'endroits :** un accent écrit en majuscule (замОк) parvient
  désormais aussi à HolosTTS et à Chatterbox, une marque dans un mot en majuscules (ЗАМ+ОК) ne se perd plus, et un mot
  marqué à côté d'un nombre garde la bonne grammaire : 5 тр+авня.
* **Les phonèmes d'OmniVoice sont bien lus :** les chiffres d'accent de [B EY1 S] étaient lus comme des mots.
* **Turc avec Chatterbox :** le ı ne devient plus un i.
* **Livres en persan et en langues indiennes :** les caractères de liaison invisibles, qui font partie de l'orthographe,
  ne sont plus supprimés à l'importation.
* **Moins d’étiquettes en mode commercial :** un modèle ou un module réservé à l’usage personnel est grisé et dit
  pourquoi au survol ; l’étiquette « Usage personnel uniquement » à côté a disparu.
* **Installer un module n’arrête plus l’application :** le moteur vocal continue de tourner pendant l’installation d’un
  module, on peut donc supprimer des prises et produire de la parole ; il redémarre une fois l’installation et le
  travail en cours terminés.
* **Plus de seconde proposition d’installation :** après une installation, les écrans ne proposent plus pendant quelques
  secondes d’installer à nouveau le module.
* **Progression de téléchargement juste :** le téléchargement d’un modèle ne compte que ses propres fichiers ; ce que
  d’autres programmes écrivent sur le disque ne la gonfle plus, et la barre ne s’arrête plus à 97 %.

## 0.13.2

* **Texte de licence de la version du Mac App Store :** il nomme désormais Vadym Hevlich, qui publie Mimvox sur l'App
  Store, comme celui qui y accorde la licence. Rien d'autre ne change, et rien ne change dans les autres versions.

## 0.13.1

* **Créer des voix avec VoxCPM2 dans bien plus de langues :** si dots.tts est aussi installé, une voix décrite à VoxCPM2
  parle aussi des langues comme l'ukrainien, le tchèque et le roumain, avec la prononciation d'un locuteur natif. Cela
  fonctionne en mode commercial.
* **La liste des langues de Créer en dit plus :** elle indique la clarté de chaque langue et si elle nécessite dots.tts.
  Si vous choisissez une telle langue ou un modèle qui n'est pas installé, l'application propose de l'installer.
* **dots.tts produit beaucoup moins d'extraits muets :** il renvoyait parfois quelques secondes de silence au lieu d'une
  phrase.
* **L'avertissement de l'API correspond au mode :** quand vous activez l'API en mode commercial, il ne dit plus que
  l'usage commercial est interdit.
* **Une voix en un seul fichier :** **Enregistrer dans un fichier…** sur une voix l’enregistre, avec ses extraits de
  référence et son modèle entraîné, dans un fichier `.mimvoice`. Sur un autre ordinateur, ouvre-le avec **Importer un
  modèle de voix…** > **Ouvrir un fichier de voix…**.

## 0.13.0

* **Indication de l'accent tonique pour le russe :** quand le russe est choisi dans **Style** > **Langue**, « Parler »
  et « Livre » indiquent comment marquer l'accent d'un mot : un + devant la voyelle accentuée, comme dans м+ука.
* **Une marque propre à Mimvox dans le son :** la parole générée porte désormais de très petites variations de volume au
  lieu du filigrane Perth de Resemble AI, pour que Mimvox puisse reconnaître sa propre parole. Celle de Chatterbox porte
  toujours Perth en plus.
* **Vérifier un fichier :** **Réglages** > **Vérifier un fichier** cherche cette marque dans le son d'un fichier audio
  ou vidéo et dit où elle a été entendue. Cela fonctionne sans internet. Les fichiers créés avec la version 0.12.3 ou
  antérieure n'ont pas de marque lisible.
* **Une licence pour l'usage commercial :** le nouveau sélecteur **Personnel** / **Commercial** en haut de la fenêtre
  vous permet de vendre ce que vous créez, avec une licence achetée une seule fois : [licence
  commerciale](https://hevlich.com/mimvox/commercial). Le mode commercial grise OmniVoice, les voix inventées avec lui
  dans « Créer » et l'accent tonique ukrainien exact, et inscrit votre numéro de licence dans la parole que vous y
  créez. Le mode personnel reste gratuit. Il faut au mode commercial un modèle vocal qui autorise l'usage commercial,
  par exemple ZONOS3-Mini (2,7 Go) : installez-en un avant si vous n'avez qu'OmniVoice.
* **La licence commerciale avec `mimvox-server` :** `mimvox-server licence` charge une licence, choisit le mode et
  affiche l'état. Si le mode commercial est choisi, le serveur ne démarre pas sans licence valide.
* **Une petite carte sur la licence :** sans licence, l'application l'affiche dans le coin au plus une fois par jour, 5
  à 10 minutes après le démarrage et jamais pendant qu'elle travaille. **Ne plus afficher** la masque pour de bon.

### Changements majeurs

* **Versions antérieures :** la fenêtre des mises à jour ne propose plus les versions antérieures à celle-ci. Elles ne
  connaissent ni les modes Personnel et Commercial ni la licence. Elles restent sur la [page des versions](https://github.com/tarpetos/mimvox/releases).

## 0.12.3

* **ZONOS3-Mini parle clairement sur un Mac :** sur Apple Silicon, il disait surtout du charabia et y passait des
  minutes. Il y fonctionne maintenant sur le processeur, plusieurs fois plus rapide que le GPU du Mac pour ce modèle.
* **Les nombres, les dates et les heures sont bien lus :** dans la plupart des langues, un nombre placé avant une
  nouvelle phrase était coupé en deux (« 2026. Puis » donnait « deux cent deux, 6 »), tout comme des dates telles que
  `28. října` ou `28. Oktober`. Les dates (`28.10.2026`), les heures (`17:45`), les grands nombres (`1.250.000`) et les
  intervalles (`10–20`) sont maintenant lus comme on les dit, dans les 39 langues où Mimvox écrit les nombres en toutes
  lettres.
* **Les unités et abréviations tchèques sont lues en entier :** `799 Kč`, `15 %`, `130 km/h`, `např.`, `atd.` et `ul.`
  étaient épelés ou devenaient du bruit. Ils sont maintenant lus comme des mots à la bonne forme, tout comme `2 knihy`
  (« dvě knihy »), `do 5 km` et `Karel IV.`.
* **L'application en tchèque :** chaque écran, les messages du moteur vocal, les notes de version et le README. Sur un
  système en tchèque, le premier démarrage le choisit ; le drapeau de la barre du haut permet d'y passer.
* **L'entraînement de la voix utilise un GPU Intel même sans git :** l'installation ne pouvait le préparer pour les GPU
  Intel que sur un ordinateur avec git ; ailleurs, il tournait sur le processeur. Sur un ordinateur avec un GPU Intel,
  un Mimvox déjà installé demande de relancer l'installation. Quand le GPU ne peut pas faire une étape de
  l'entraînement, le processeur prend le relais. L'entraînement sur un GPU Intel est aussi plus rapide et prend moins de
  mémoire.

## 0.12.2

* **Plus de fausses erreurs pendant l'installation d'un module :** chaque onglet indiquait que le moteur ne fonctionnait
  pas et demandait d'appuyer sur **Réessayer**, alors que ce bouton n'était pas à l'écran. L'application indique
  maintenant que l'installation est en cours et que le moteur redémarrera de lui-même.
* **ZONOS3-Mini dit les phrases courtes une seule fois :** une phrase de 3 à 5 mots était souvent répétée ou finissait
  en charabia, surtout avec l'accent américain natif.
* **Les marques de style de ZONOS3-Mini fonctionnent en anglais :** le convertisseur d'accent effaçait `[whisper]`,
  `[shout]`, `[sad]`, `[happy]` et `[angry]`. ZONOS3-Mini ne prend dans l'extrait que le timbre de la voix ; il parle
  donc maintenant sans ce convertisseur, et le choix **Accent** n'est pas affiché pour lui.
* **« Convertir la voix » fonctionne avec une voix non entraînée :** un fichier est converti à partir de son court
  extrait, avec le convertisseur du module **Accent natif**. Une voix entraînée utilise toujours son propre modèle et
  ressemble davantage ; le mode recommande donc l'entraînement et a un bouton pour cela.
* **Les réglages de l'API sont entièrement traduits :** le bouton à côté du port (**Appliquer**) et les messages
  expliquant pourquoi l'API ne peut pas démarrer restaient en anglais dans toutes les langues.
* **ZONOS3-Mini ne saute plus rien et crie vraiment :** avec certaines voix, il produisait parfois un silence à la place
  d'une phrase, et une réplique d'un ou deux mots finissait souvent en charabia. Chaque marque de style a maintenant son
  propre son : `[whisper]` est un vrai chuchotement, `[sad]` est plus grave, plus lent et plus doux, `[happy]` et
  `[angry]` ne crient plus, et `[shout]` crie.
* **Les messages sur un élément manquant disent quoi faire dans l'application :** pour la traduction, la suppression de
  la musique et l'accent natif, ils citaient l'installation ou ses scripts. Ils renvoient maintenant à **Réglages** >
  **Modules**.
* **L'accent natif prend deux fois moins de place :** le module fait maintenant 1,1 Go au lieu de 2 Go. Il utilise le
  convertisseur de voix de Chatterbox au lieu de Seed-VC et partage son fichier avec le module **Chatterbox**. Après la
  mise à jour, l'application demande de relancer l'installation une fois ; celle-ci supprime ensuite l'ancien
  convertisseur.
* **ffmpeg s'installe de façon fiable :** l'installation sous Windows et Linux pouvait échouer avec « HTTP Error 404 »
  pendant le remplacement de la dernière version de ffmpeg sur son serveur. Elle prend maintenant une version fixe,
  ffmpeg 9.1, et vérifie le fichier avant de l'utiliser.

## 0.12.1

* **L'installation d'un modèle ne semble plus bloquée :** dans la version 0.12.0, la progression s'arrêtait à 1,3 Go
  alors que le téléchargement continuait. L'installation demande maintenant la taille réelle aux serveurs avant de
  télécharger, et l'application indique quel modèle est installé. Après **Annuler**, l'essai suivant ne compte que ce
  qui reste.
* **Tailles réelles des modules :** la taille affichée à côté de chaque module est désormais ce que votre ordinateur
  doit encore télécharger, demandé aux serveurs, ou ce que libère la suppression du module. L'application affichait
  auparavant des nombres fixes.

## 0.12.0

* **Deux modèles de clonage vocal de plus :** ZONOS3-Mini (3,7 Go, 43 langues) est plus rapide qu'OmniVoice et suit
  `[whisper]`, `[shout]`, `[sad]`, `[happy]` et `[angry]`. dots.tts (6,6 Go, 52 langues) est environ 2 fois plus lent.
  Les deux tournent sur la carte graphique et sur le processeur. Ils s'installent dans **Réglages** > **Modules**.
* **Mimvox dans Docker :** l'image `ghcr.io/tarpetos/mimvox` fait tourner l'API locale et le serveur MCP sans fenêtre,
  sur une carte NVIDIA ou le processeur, avec les modèles dans un volume.
* **Installer sur un serveur sans écran :** le paquet Linux se configure désormais depuis le terminal, comme l'explique
  [On a server](https://github.com/tarpetos/mimvox/blob/master/docs/usage.md#on-a-server) ; auparavant, la configuration
  s'arrêtait parce qu'elle ne trouvait pas uv. Lancé sans écran, `mimvox` le dit au lieu de planter, et `mimvox
  --version` affiche la version.
* **Mises à jour du .deb :** une installation `.deb` se met désormais à jour comme les autres. **Mettre à jour** dans
  l'application installe la nouvelle version sans mot de passe, et `apt upgrade` l'apporte aussi. Pour cela, le paquet
  ajoute son propre dépôt signé ; la version actuelle demande une dernière installation manuelle.
* **Les onglets changent aussitôt :** passer entre Voix, Parler, Montage et Créer ne se fait plus en fondu, ce qui était
  lent et saccadé sur un écran 4K.
* **Suppression sans à-coup :** après la suppression d'une voix ou d'une prise dans Créer, le reste de la liste glisse à
  sa place et la voix suivante de la liste devient active. Les boutons de lecture des prises ont un contour.
* **MP3, MP4 et d'autres formats s'ouvrent sur un Mac :** Mimvox n'y trouvait pas ffmpeg, même celui de Homebrew, et
  refusait tout sauf WAV, FLAC, OGG et AIFF. L'installation ajoute maintenant sa propre copie, et une application qui
  n'en a pas demande de relancer l'installation. Quand un fichier est refusé, le message cite les formats qui
  fonctionnent sur votre ordinateur ([#360](https://github.com/tarpetos/mimvox/issues/360)).
* **Meilleure traduction dans le Montage :** « Traduire et doubler » utilise maintenant Hy-MT3 (Apache-2.0) au lieu de
  NLLB-200. Il n'oublie presque jamais une phrase et il est plus précis dans la plupart des langues. La prochaine mise à
  jour le télécharge (1,4 Go, plus 5,1 Go avec la meilleure traduction) et supprime les anciens modèles. Le bosnien est
  traduit en croate.
* **Trois nouvelles langues :** Mimvox parle gujarati, odia et macédonien, avec OmniVoice ou dots.tts, et propose des
  textes à lire pour enregistrer une voix dans ces langues.
* **Toutes les langues sans OmniVoice :** VoxCPM2, Chatterbox, ZONOS3-Mini et dots.tts parlent à eux quatre les 70
  langues. [La clarté de chaque modèle dans chaque langue](https://github.com/tarpetos/mimvox/blob/master/docs/voice-benchmark.md).
* **Des transcriptions justes dans 19 langues de plus :** le module facultatif Omnilingual ASR (3,9 Go) transcrit
  correctement le géorgien, le birman, le khmer, le lao, l'hébreu, le bengali, le malayalam et 12 autres langues où
  Whisper se trompe : les mots de l'extrait d'une voix, à partir duquel la voix est copiée, et les transcriptions de
  **Montage**. L'application le propose là où une de ces langues est choisie, et il est dans **Réglages** > **Modules**.
* **L'API et les assistants IA en font plus :** les outils MCP acceptent les options de voix de l'application (qualité,
  expressivité, fidélité de la voix, accent américain natif, accent tonique ukrainien exact) ainsi que le modèle et le
  traducteur dans `dub_video`, qui double aussi des fichiers audio. De nouveaux outils donnent à une voix un extrait par
  langue (`voice_sample`) et ajoutent des chapitres à un livre, les relisent ou changent ses réglages (`manage_book`) ;
  `voice_recordings` retire le bruit d'une prise. L'API compatible OpenAI ne liste que les modèles installés, accepte
  les mêmes options et transcrit la parole avec `/v1/audio/transcriptions`.
* **Chatterbox finit ses phrases :** il coupait les phrases longues en chinois, en japonais et en coréen.
* **L'accent natif ne dépasse plus le volume de votre enregistrement :** il sortait jusqu'à 6 dB plus fort, et les sons les
  plus forts étaient écrêtés.
* **Suppression de la musique plus propre :** le Montage et les références de voix séparent maintenant la voix et la
  musique avec Mel-Band RoFormer au lieu de Hybrid Demucs. La voix et le fond sonore sont tous deux plus propres. C'est
  plus lent : 10 minutes de son prennent environ 20 secondes sur une RTX 4070, et plus de 20 minutes sans carte
  graphique. La prochaine mise à jour le télécharge (0,9 Go) et supprime l'ancien modèle.
* **Auto choisit le modèle le plus clair :** dans « Parler », « Livre » et « Montage », **Auto** prend le modèle
  installé qui parle la langue le plus clairement selon nos mesures, et non plus le premier de la liste. Choisissez un
  modèle par son nom pour toujours utiliser celui-là.
* **Lignes bien centrées dans « Livre » :** la ligne sur la division des longs chapitres et celle sur la liste d'attente
  sont maintenant au milieu entre leurs séparateurs.
* **Liste de livres plus claire :** un livre arrêté avant toute lecture affiche maintenant « pas encore lu » au lieu de
  « 0 s », et une ligne ne se coupe plus entre un nombre et son unité.
* **Qualité et vitesse de chaque modèle :** le menu « Modèle » indique avec quelle clarté chaque modèle parle la langue
  choisie (**Bonne**, **Moyenne** ou **Faible**) et sa vitesse, et la liste des langues de « Parler » et « Montage »
  indique la clarté de chaque langue. Laissez le pointeur sur une marque pour lire ce qu'elle signifie. Tout vient de
  nos mesures.

## 0.11.1

* **Installation sur openSUSE et les autres systèmes Linux qui rangent les certificats ailleurs qu'Ubuntu :** l'AppImage
  télécharge les modèles ; avant, chaque téléchargement échouait avec `FileNotFoundError`.
* **L'API locale et MCP de nouveau à jour avec l'application :** les erreurs donnent leur `reason` (comme `loading` ou
  `path.denied`), la description de l'API sur `/docs` couvre les cartes graphiques AMD et Intel, tous les composants et
  les réglages avec lesquels la lecture d'un livre continue, et les assistants IA connaissent toutes les méthodes du
  moteur.

## 0.11.0

* **La suppression du bruit améliorée tourne uniquement sur la carte graphique :** un enregistrement nettoyé pendant
  l'entraînement d'une voix, ou quand la carte manquait de place, partait vers Inworld Voice Isolator sur le processeur,
  qui prenait plus de temps que le moteur n'en accorde (des dizaines de minutes par minute de parole avec la version
  d'AMD) et échouait. La suppression du bruit intégrée fait maintenant cette copie en quelques secondes, et un
  ordinateur sans carte graphique n'installe plus ce module.
* **GPU AMD sous Windows :** les cartes Radeon RX 6000 et plus récentes font tourner Mimvox sur le GPU sous Windows,
  avec la version ROCm de PyTorch d'AMD. Une installation configurée sur le processeur passe sur la carte à la prochaine
  mise à jour.
* **GPU Intel, nouveau et pas encore testé sur du vrai matériel :** les cartes Intel Arc et les processeurs Core Ultra
  avec graphismes Arc font tourner Mimvox sur le GPU sous Windows et Linux. Si vous en avez un, dites-nous comment ça
  s'est passé dans [#233](https://github.com/tarpetos/mimvox/issues/233).
* **L'installation accepte `--backend cuda|rocm|xpu|cpu`** pour une carte qu'elle ne trouve pas d'elle-même.
* **Un module arrêté à mi-chemin s'installe à l'essai suivant :** quand l'ajout d'Entraînement de voix ou d'Accent natif
  s'arrêtait pendant la décompression de ses fichiers (Annuler, application fermée, plantage), chaque essai suivant
  échouait en une seconde et l'application n'affichait que « un problème est survenu pendant l'installation ».
  L'installation termine désormais le module par-dessus ce qui restait.
* **Les modules s'installent même quand un autre git passe en premier dans le PATH :** sous Windows, l'ajout
  d'Entraînement de voix ou d'Accent natif échouait aussitôt quand le git d'un autre programme (comme celui de
  devkitPro) passait avant Git for Windows dans le `PATH` et ne pouvait pas vérifier le certificat de GitHub. Quand git
  ne peut pas récupérer le code source du module, l'installation le télécharge désormais sous forme d'archive.
* **L'installation garde un journal :** tout ce que l'installation affiche en installant, mettant à jour ou déplaçant le
  dossier de données est désormais écrit dans `logs/setup.log` du dossier de données (dans le dossier de réglages de
  Mimvox si le dossier de données est inutilisable), et une installation ou un module qui échoue affiche un bouton
  Ouvrir le journal, pour pouvoir lire la raison.
* **La désinstallation supprime un dossier de données au nom non anglais ou au chemin long :** sous Windows, retirer le
  moteur vocal et ses modèles, ou tout, laissait le dossier de données intact quand son chemin contenait des lettres
  comme le cyrillique (`D:\Мої голоси\дані`) ou dépassait 260 caractères, si bien que des dizaines de gigaoctets
  restaient sur le disque.
* **Mises à jour dans un dossier de données avec `:` dans son chemin :** sous Linux et macOS, l'application ne pouvait
  pas mettre à jour une installation dont le dossier de données a un `:` dans son chemin (comme `~/old:install`) :
  l'installation s'arrêtait aussitôt et l'application n'affichait qu'un échec général. L'application met désormais à
  jour une telle installation comme le fait `setup.sh`.
* **Le système vérifie les chemins :** un fichier, un dossier ou un nom de fichier inutilisable (un dossier là où un
  fichier est attendu, un nom que Windows changerait, par exemple terminé par un point, un chemin trop long pour
  Windows, un dossier qui n'existe pas) est désormais refusé avec une phrase claire, au lieu d'une erreur technique,
  d'un plantage ou d'un fichier enregistré dans un autre dossier.
* **`MIMVOX_FFMPEG` et `MIMVOX_UV` sont stricts :** si l'une est définie et ne désigne aucun ffmpeg ou uv, Mimvox le dit
  et ne démarre pas, au lieu de prendre une autre copie sans rien dire ; les autres réglages de dossiers et de fichiers
  `MIMVOX_*` sont vérifiés de la même façon.
* **Une note d'emplacement d'installation abîmée ouvre l'écran d'accueil :** si `location.toml`, qui note où Mimvox est
  installé, ne peut pas être lu ou désigne un dossier inutilisable, l'app ouvre l'écran d'accueil avec un avertissement
  pour choisir de nouveau l'emplacement d'installation, et l'installation s'arrête, au lieu que les deux prennent le
  dossier par défaut.
* **Les chemins arrivent intacts aux autres programmes:** ffmpeg, uv, le moteur et le gestionnaire de fichiers reçoivent
  un chemin qu'ils lisent comme le même fichier ; vos propres entrées `PATH` et `PYTHONPATH` restent inchangées ;
  déplacer les données, retirer l'environnement et désinstaller fonctionnent dans des dossiers à plus de 260 caractères
  de profondeur. Un dossier dont le nom contient `;` (Windows) ou `:` (Linux, macOS) est refusé par une phrase quand
  vous le choisissez, car les programmes qu'il contient seraient introuvables. Un dossier de données atteint par un lien
  (symlink) se déplace désormais comme les autres, et un déplacement qui échoue laisse Mimvox sur l'ancien dossier.
* **Un disque plein, un fichier occupé ou un dossier de données disparu sont dits clairement :** quand le disque se
  remplit, qu'un autre programme tient un fichier, qu'un dossier est en lecture seule ou que le lecteur du dossier de
  données disparaît pendant que Mimvox travaille, il le dit en une phrase claire au lieu de « Une erreur s'est produite
  », et un résultat, un export ou des sous-titres coupés ne restent pas comme s'ils étaient terminés. L'export en WAV
  sur un disque plein garde le fichier déjà présent, et des réglages qui ne peuvent pas être enregistrés (disque plein,
  lecteur en lecture seule) sont signalés par un avertissement, les anciens réglages restant tels quels.
* **Un déplacement des données arrêté peut être relancé :** un déplacement du dossier de données qui s'arrête, sur un
  disque plein ou parce qu'il a été arrêté, se termine quand vous le relancez, sans laisser de fichier de
  l'environnement coupé ; retirer une partie sur un lecteur en lecture seule se termine par un message au lieu d'une
  erreur technique.
* **Une voix dont la suppression a été arrêtée reste dans la liste :** quand un autre programme tient un fichier d'une
  voix que vous supprimez, la voix reste dans la liste et l'application dit pourquoi, jusqu'à ce qu'elle puisse être
  supprimée.
* **Les fichiers que nomme le moteur sont vérifiés aussi :** un résultat ou un autre fichier d'une réponse du moteur est
  vérifié par le système avant que l'application l'utilise, et un fichier inutilisable est refusé avec une phrase.

## 0.10.5

* **uv 0.13.13 :** les installateurs et `setup.sh` / `setup.cmd` embarquent désormais uv 0.13.13 au lieu de 0.12.18, la
  dernière d'une ancienne série qui coupait encore les chemins avec des espaces dans certains arguments.
* **Emplacement d'installation sous Windows :** un dossier de données dont le chemin est trop long pour Windows (plus de
  80 caractères, chemins longs désactivés) est refusé tout de suite avec une phrase claire, au lieu que l'installation
  échoue à mi-chemin ; les guillemets autour d'un emplacement collé sont retirés, et l'app démarre son moteur même
  depuis un dossier dont le chemin contient `;`.
* **Les longs livres n'épuisent plus la mémoire :** le filigrane inaudible gardait environ 20 MB de mémoire pour chaque
  morceau de voix marqué, si bien qu'un long livre pouvait remplir toute la mémoire de l'ordinateur en quelques heures ;
  sous Windows, le bureau pouvait cesser de répondre. Le filigrane reste maintenant sous 1 GB, quelle que soit la
  longueur du livre.
* **La protection de la mémoire sous Windows ne compte que le fichier d'échange que Windows peut vraiment agrandir :**
  elle supposait qu'un fichier d'échange géré par Windows pouvait atteindre trois fois la RAM, mais Windows l'arrête à
  un huitième de son disque, si bien que la protection pouvait laisser Mimvox utiliser plus de mémoire que l'ordinateur
  n'en avait.

## 0.10.4

* **L'installation fonctionne de nouveau sous Windows :** dans la 0.10.2 et la 0.10.3, l'application installée ne pouvait
  pas installer le moteur vocal ni les modèles de voix sous Windows (« invalid value ... for '--constraints' »).
  L'application transmettait son dossier à l'installation sous la forme longue de Windows `\\?\D:\...`, que
  l'installation transformait en adresse de fichier erronée. Linux et macOS n'étaient pas concernés.
* **La note sur la liste d'attente s'affiche dès le début pour un long livre :** Livre n'affichait la note sur la lecture
  plus rapide dans le cloud qu'une fois la durée de création connue : sur un Mac, et avec les modèles sans estimation de
  vitesse, elle n'apparaissait qu'après le premier chapitre. Tant qu'aucune vitesse n'est connue, elle s'affiche
  désormais quand le livre est long pour toute vitesse que l'ordinateur peut atteindre : plus d'une demi-heure d'audio
  sur un Mac ou le processeur, plus de cinq heures sur une carte graphique. La durée de création n'apparaît toujours
  qu'une fois connue.

## 0.10.3

* **La durée de création d'un livre est de nouveau juste :** la 0.10.2 gardait une seule vitesse mesurée pour toutes les
  façons de lire, si bien qu'après un livre ukrainien lu par HolosTTS, environ 50 fois plus vite que le temps réel, un
  livre anglais lu par OmniVoice affichait des minutes au lieu d'heures. Une vitesse mesurée ne vaut désormais que pour
  le même modèle, la même qualité, la même voix, la même langue et le même nombre de voix ; avec d'autres réglages,
  « Livre » affiche l'estimation d'après la carte graphique jusqu'à ce qu'un chapitre soit lu. Sans chapitre choisi, il
  n'affiche aucune durée.
* **Redémarrage après une mise à jour :** l'entrée de l'AppImage dans le menu pointe vers la nouvelle version dès
  qu'elle est installée, y compris quand la mise à jour s'installe à la fermeture, et l'application redémarrée attend
  que l'ancienne se ferme au lieu de parfois ne pas s'ouvrir.

## 0.10.2

* **L'installation fonctionne dans des dossiers avec des espaces :** l'installation du moteur de parole et des modèles
  de voix échouait avec « File not found » quand Mimvox ou son dossier de données se trouvait dans un chemin contenant
  un espace, comme `D:\Program Files`. Corrigé sous Windows, macOS et Linux.
* **Autres chemins avec des caractères inhabituels :** les photos avec un `%` dans leur nom ou leur dossier
  s'affichent désormais et entrent dans les vidéos ; sous Windows, **Afficher dans le dossier** sélectionne le fichier
  même quand son chemin contient des espaces ou des virgules ; le programme de désinstallation trouve un dossier de
  données avec des lettres hors ASCII, comme `D:\Тарас\mimvox` ; les voix des personnages démarrent aussi depuis ces
  dossiers ; la ligne de l'AppImage dans le menu Linux lance l'application même quand le dossier personnel a un `%`
  dans son nom.
* **Sous Linux, ffmpeg vient de GitHub :** quand ffmpeg n'est pas installé, l'installation télécharge une version
  portable. Le site d'où elle venait ne répondait souvent pas à temps, et cette étape échouait ; l'installation prend
  désormais les mêmes versions que sous Windows.
* **La durée d'une tâche, avant qu'elle commence :** « Livre » affiche le temps nécessaire pour les chapitres choisis,
  d'abord d'après la carte graphique ou le processeur puis, dès qu'un chapitre est lu, d'après la vitesse réelle de
  cet ordinateur. « Parler » l'affiche à côté du nombre de mots au-delà d'une minute de parole, « Entraîner » indique
  combien de temps un entraînement a pris sur cet ordinateur, et « Montage » le donne avant un doublage, d'après les
  résultats précédents.
* **Une liste d'attente pour une licence à paiement unique prévue :** « Livre » (pour un travail de plus de 30
  minutes), « Entraîner » et l'avis « Aucun GPU trouvé » ont une ligne avec **Rejoindre la liste d'attente**, qui
  ouvre une page web ; l'application elle-même n'envoie rien. **Ne plus afficher** masque la ligne définitivement.
  Mimvox reste gratuit.
* **OmniVoice parle six langues de plus :** l'hébreu, le malais, le tagalog, le khmer, le lao et le birman, qui
  fonctionnent donc sans VoxCPM2 ni Chatterbox. Quand VoxCPM2 est installé, « Auto » et « Créer » le choisissent
  toujours pour l'hébreu, le khmer, le lao et le birman, qu'il prononce plus distinctement.
* **Les notes de version suivent aussi le changement de langue :** jusqu'au redémarrage, la fenêtre « Mises à jour »
  affichait les notes dans la langue avec laquelle l'application avait démarré. Les titres du lecteur, les notes
  d'enregistrement, les messages d'installation et d'entraînement et l'erreur sur le port de l'API changent désormais
  eux aussi tout de suite.

## 0.10.1

* **Supprimer le bruit de fond d'une prise enregistrée :** une prise sauvegardée a un sélecteur **Original | Sans
  bruit** à côté de **Écouter**. **Sans bruit** utilise une copie sans le bruit de fond pour l'entraînement, l'extrait
  de référence et « Parler » ; **Original** rétablit l'enregistrement tel quel. Le bruit est supprimé pendant que vous
  enregistrez (DPDFNet2 de Ceva, basé sur DeepFilterNet, un modèle de 10 MB qui tourne sur le processeur), si bien que
  la copie est prête dès que vous arrêtez, même sur un ordinateur sans carte graphique. Si vous changez pendant la
  lecture de la prise, elle continue au même endroit, ce qui permet de comparer facilement les deux. Le composant
  optionnel **Suppression du bruit améliorée**, dans « Réglages » > « Modules », donne des copies plus propres (Inworld
  Voice Isolator), créées la première fois que vous appuyez sur **Sans bruit**. Cette version nécessite une mise à jour
  de l'installation.
  Sous macOS 13, seule la **Suppression du bruit améliorée** fonctionne, car DPDFNet2 exige macOS 14.
* **La parole générée est marquée comme créée par IA :** toute la parole que produisent « Parler », « Livre »,
  « Montage » et « Créer » (y compris via l'API et MCP) porte un filigrane inaudible (Perth de Resemble AI), et ses
  fichiers une étiquette « AI-generated with Mimvox », conservée dans les exports et les vidéos.
* **L'entraînement n'est plus arrêté faute de mémoire quand il en reste beaucoup :** sous Linux, un court blocage, par
  exemple quand un entraînement enregistre sa progression, comptait comme un manque de mémoire même avec la plus grande
  partie de la RAM libre. Mimvox n'arrête désormais un modèle que si l'ordinateur doit en plus relire de la mémoire
  depuis le disque.
* **OmniVoice peut utiliser une nouvelle voix sur des cartes comme la GTX 1650 :** la vérification d'un nouvel extrait
  de référence y échouait, car les poids en demi-précision de Whisper donnent des résultats invalides sur ces cartes.
  Whisper se relance désormais en pleine précision et la garde pour le reste de la session.
* **MCP liste les modèles :** le nouvel outil `list_models` donne chaque modèle de clonage vocal installé avec ses
  langues et les marques vocales qu'il utilise. Les outils pour les livres et pour « Redire » indiquent que les marques
  y fonctionnent aussi, et les outils appellent désormais Redub comme l'application : Edit (« Montage »).
* **Changer la langue de l'application change tous les textes d'un coup :** les cartes d'enregistrement se rechargent
  dans la nouvelle langue, les anciennes lignes d'erreur disparaissent, et les étapes d'installation affichent leur nom
  dans la nouvelle langue.
* **« Auto » revient dans la liste des modèles de « Parler » pour l'ukrainien :** avec HolosTTS installé, la liste
  affichait HolosTTS mais pas « Auto ».
* **Les textes restent à distance des bords :** une partie d'enregistrement avec un titre sur deux lignes a de la place
  au-dessus et en dessous, et le bouton d'export de la carte « Résultats » de « Parler » reste dans la carte dans toutes
  les langues.

## 0.10.0

* **L'application en 15 langues :** un bouton avec un drapeau dans la barre du haut choisit la langue : anglais,
  ukrainien, russe, allemand, français, espagnol, italien, japonais, chinois simplifié, portugais du Brésil, coréen,
  hindi, turc, polonais et indonésien. Au premier lancement, c'est la langue du système qui est choisie. Chaque écran
  la suit : l'installation, « Voix », « Parler », « Livre », « Montage », « Créer », « Réglages », le lecteur,
  les mises à jour, les boîtes de dialogue de fichiers, les messages d'erreur et les propres messages du moteur de
  parole (erreurs, étapes d'installation, notes d'enregistrement, niveaux de lecture et préréglages). Les descriptions
  de « Créer » pour VoxCPM2 restent en anglais, car c'est le modèle qui les lit. Les clients API et MCP gardent
  l'anglais, sauf s'ils demandent une autre langue avec `engine.language`.
* **Les notes de version dans votre langue :** la fenêtre « Mises à jour » et la proposition de mise à jour affichent
  les notes de chaque version dans la langue de l'application.
* **Ligne du menu et demande d'accès au micro traduites :** la ligne de l'application dans le menu Linux et la
  question de macOS pour l'accès au micro suivent la langue du système, dans les mêmes 15 langues.
* **Le README en 15 langues,** chacun avec ses propres boutons de téléchargement ; une barre de langues sous le titre
  permet de passer de l'un à l'autre.
* **Chaque texte tient dans la plus petite fenêtre :** dans les 15 langues à 1040×620, les titres des modes de
  « Montage » passent sur deux lignes au lieu de déborder sur la carte suivante, « Livre » garde ses boutons « Lire le
  livre » et « Pause » en vue (la partie des voix défile), le menu des langues défile au lieu de sortir de la fenêtre,
  le menu d'export affiche toutes ses options pour les photos, et les textes qui étaient coupés par « … » passent
  désormais à la ligne. Un test vérifie chaque écran dans chaque langue à cette taille.
* **Des marques vocales pour tous les modèles :** écrivez `[laugh]`, `[sigh]`, `[oh]`, `[ah]` ou `[hmm]` pour un son,
  `[whisper]`, `[shout]`, `[sad]`, `[happy]` ou `[angry]` pour lire le reste de la phrase dans ce style, et `[slow]` ou
  `[fast]` pour son débit. Le bouton **Marques** de « Parler » les insère et indique quels groupes le modèle choisi
  n'utilise pas et quel modèle les utilise ; elles sont surlignées dans le texte, et une ligne en dessous liste les
  marques que le modèle ignore. Les mêmes marques fonctionnent dans « Livre », « Montage », l'API et MCP
  ([#213](https://github.com/tarpetos/mimvox/issues/213)).
* **Un guide dans « Parler » :** **Fonctionnement des marques**, dans la liste des marques, explique les marques
  vocales, l'accent tonique (`+` avant la voyelle accentuée) et les phonèmes d'OmniVoice, avec un exemple pour
  chacun ; sa flèche ramène à la liste. Le nombre de mots et la durée de la parole sont passés sur la ligne sous la
  zone de texte, et **Ouvrir un fichier texte** est devenu une icône, si bien que la rangée au-dessus du texte tient
  dans toutes les langues.
* **« Parler » remarque un texte dans une autre langue :** quand le texte semble être dans une autre langue que celle
  choisie, une ligne sous **Langue** le signale, et **Changer** choisit la langue du texte.
* **Quatre onglets :** « Voix » (« Enregistrer » et « Entraîner » derrière un sélecteur
  « 1 Enregistrer | 2 Entraîner », la progression de l'entraînement sur l'onglet), « Parler », « Montage »
  (anciennement Redub), « Créer » ; les onglets font la largeur de leur nom dans toutes les langues.
* **Une vidéo se lit dans la barre du lecteur :** son image apparaît en miniature à côté du titre sur chaque écran. Un
  clic l'affiche en grand, où un clic la met en pause ou la reprend ; Échap, un clic à côté ou un autre onglet la remet
  à sa place. Un double-clic (ou le bouton « Plein écran ») n'affiche que l'image sur tout l'écran ; Échap en sort.
* **Le volume dans la barre du lecteur :** un curseur et un bouton pour couper le son ; le niveau est conservé pour
  le prochain lancement.
* **Les messages ne cachent plus les boutons :** un message apparaît désormais sous la barre du haut, alors qu'il
  cachait auparavant « Générer » et les autres boutons en bas d'un écran pendant quelques secondes.
* **« Montage » sans voix :** la ligne qui vous demande d'ajouter une voix passe à la ligne au lieu de glisser sous le
  bouton principal.
* **Le mode « Livre » reste rapide avec les longs livres :** seuls les chapitres proches de la partie visible de la
  liste sont construits, et les chapitres d'un livre lu ne sont plus hachés à nouveau à chaque rafraîchissement. Avec
  un livre de 46 chapitres, un rafraîchissement de « Parler » prend 0.85 ms au lieu de 1.3 à 2.1 ms, et le pointeur
  qui le survole 0.35 ms par image au lieu de 0.5. Les builds de développement compilent leurs dépendances avec
  optimisation, ce qui les rend environ trois fois plus rapides.
* **Un Mac chargé fait tourner les modèles au lieu de les arrêter :** avec beaucoup de programmes ouverts, macOS
  déplace leur mémoire inactive vers le swap pendant le chargement d'un modèle, et Mimvox arrêtait OmniVoice pour
  cela alors que 30% de la RAM était disponible, si bien que rien ne pouvait parler. Un modèle n'est désormais arrêté
  que quand le Mac relit la mémoire placée dans le swap, c'est-à-dire quand il ralentit. Sur un Mac de 24 GB avec
  Chrome, Telegram et Cursor ouverts, OmniVoice parle de nouveau ; à côté d'un programme qui occupe 13 GB, il est
  toujours arrêté en moins d'une seconde.
