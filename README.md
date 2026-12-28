# wiki-forum-rust

Application en Rust, à mi-chemin entre un wiki et un forum, pour Windows 11.
Cette première version contient le wiki : des pages en Markdown, classées par
catégories et par tags, avec une recherche.

## Utilisation

L'application tient dans un seul fichier, `wiki-forum.exe`, et n'installe rien.
Il se lance depuis n'importe quel dossier, sans droits d'administrateur. Le wiki
se trouve dans `C:\Utilisateurs\<nom>\Wiki Forum` :

- `wiki.db` contient toutes les pages ;
- `images` contient les images affichées dans les pages ;
- `sauvegardes` reçoit une copie du wiki avant chaque import ;
- `emplacement.json`, `connexion.json` et `couleurs.json` sont les réglages.

Le wiki peut aussi se trouver dans une base MySQL sur un serveur : voir « Base en
ligne ». Sinon, l'application ne se connecte à Internet que pour chercher une mise
à jour, quand on le lui demande.

| Raccourci | Action |
|---|---|
| Ctrl+N | Nouvelle page |
| Ctrl+J | Note du jour |
| Ctrl+S | Enregistrer la page |
| Ctrl+F | Rechercher |

La recherche porte sur le titre, le contenu, la catégorie et les tags, sans
tenir compte des majuscules ni des accents. Une catégorie ou un tag se crée en
l'écrivant dans une page, et disparaît avec la dernière page qui l'utilise.

## Écrire une page

La barre d'outils au-dessus du texte évite de connaître le Markdown : titres,
gras, italique, barré, listes à puces, numérotées ou de tâches, citation, code,
lien web, lien vers une page, tableau et ligne de séparation. Un bouton
s'applique au texte sélectionné, au mot où se trouve le curseur, ou insère un
exemple à remplacer. Cliquer une seconde fois retire la mise en forme, et Ctrl+Z
annule.

Quand on sélectionne du texte à la souris, une petite barre avec les boutons les
plus utiles s'affiche aussi sous le curseur.

Le bouton « Insérer une image », à droite de la barre, ouvre une fenêtre pour
choisir une ou plusieurs images PNG, JPEG, GIF ou WebP, de 8192 pixels de côté au
maximum. Elles sont copiées dans `images`, puis affichées après la ligne
du curseur : l'original peut ensuite être déplacé ou supprimé. Dans le texte, une
image s'écrit `![Mon chat](chat.png)`. La retirer d'une page ne supprime pas sa
copie dans `images`. Une image importée, trop grande pour la carte graphique du
PC, est remplacée par un message.

## Liens entre pages

`[[Titre de la page]]` crée un lien vers une autre page, sans tenir compte des
majuscules ni des accents. `[[Titre de la page|autre texte]]` affiche un autre
texte. Un lien rouge mène à une page qui n'existe pas encore : cliquer dessus la
crée avec ce titre.

En bas de chaque page, « Pages qui renvoient ici » donne la liste des pages qui
contiennent un lien vers elle.

Quand une page est renommée, les liens qui y mènent sont corrigés dans toutes les
pages. Le texte choisi après `|` ne change pas. Les pages corrigées gardent leur
date, et leur ancien contenu rejoint leur historique. Un titre qui contient `|`,
`[[` ou `]]` ne peut pas s'écrire dans un lien : les liens gardent alors l'ancien
titre et deviennent rouges.

## Notes journalières

Le bouton « Note du jour » ouvre la note d'aujourd'hui, ou la crée avec la date
pour titre. C'est une page comme les autres, rattachée à un jour. Son titre peut
être changé : elle garde sa date.

« Notes Journalières », à gauche, réunit ces pages, triées par date, des plus
récentes aux plus anciennes ou l'inverse. « Choisir un jour… » y ouvre un
calendrier pour retrouver la note d'un autre jour ou la créer ; les jours qui ont
déjà une note y sont en gras. Pour corriger la date d'une note, cliquer sur
« Modifier », puis sur sa date.

## Historique d'une page

À chaque modification enregistrée, la version précédente de la page est gardée :
titre, contenu, catégorie, tags et date. Le bouton « Historique », sur une page,
affiche ces anciennes versions. « Restaurer cette version » remet la page dans
cet état ; la version remplacée rejoint l'historique, on peut donc revenir en
arrière.

Si une autre fenêtre ou un autre PC a modifié la page pendant qu'on l'écrivait,
l'application le dit avant d'enregistrer. On peut alors remplacer l'autre version,
qui reste dans l'historique, ou abandonner la sienne.

Aucune version n'est supprimée automatiquement. L'historique disparaît quand on
supprime la page, et suit les pages dans les exports et les imports. Il ne garde
pas les images, seulement le texte.

## Changer les couleurs

Dans « Paramètres », « Personnaliser… » permet de choisir la couleur des boutons,
de la barre du haut et du panneau de gauche, du fond des pages, des champs de
saisie, du texte et des liens. L'interface change en même temps, et le choix est
gardé tout de suite. Une couleur se choisit à la souris ou avec son code, comme
`#90d1ff`. « Rétablir » remet la couleur d'origine de l'élément, et « Tout
rétablir » celles de tous les éléments.

L'application suit le thème clair ou sombre de Windows, et chacun des deux a ses
propres couleurs. Elles restent sur ce PC : l'export du wiki ne les contient pas.

## Changer de dossier

Dans « Paramètres », cliquer sur le dossier l'ouvre, et « Changer… » en choisit un
autre. Les pages, les images et les sauvegardes y sont copiées, et rien n'est
supprimé de l'ancien. Un dossier qui contient déjà d'autres fichiers reçoit un
sous-dossier `Wiki Forum`. S'il contient déjà un wiki, l'application propose de
l'ouvrir, ou de le remplacer après l'avoir sauvegardé.

Les réglages restent dans le dossier par défaut. Si le dossier choisi n'est plus
là, par exemple sur une clé USB débranchée, l'application le dit et ne crée pas de
wiki vide à sa place. Si `emplacement.json` est abîmé, elle demande où se trouve
le wiki.

Jusqu'à la version 0.7, le wiki se trouvait dans un dossier `donnees` à côté de
l'exécutable. Au premier lancement, la version 0.8 le copie dans le nouveau
dossier s'il n'y a pas encore de pages, sans modifier l'original. Pour cela, placer
le nouvel exécutable à côté de `donnees`. Sinon, choisir ce dossier avec
« Changer… ».

## Exporter et importer

Le bouton « Paramètres », en haut à droite, ouvre une fenêtre avec un menu
déroulant pour importer ou exporter la base. L'export réunit tout le wiki, pages
et images, dans un seul fichier `.db`, pour le sauvegarder ou l'emporter sur un
autre PC. À l'import, deux choix :

- **Ajouter à mon wiki** garde toutes les pages actuelles. Une page identique
  n'est pas ajoutée deux fois. Si deux pages ont le même titre mais un contenu
  différent, celle du fichier est ajoutée sous le nom « Titre (importée) ». Une
  image dont le nom est déjà pris est renommée de la même façon. Les liens et les
  images des pages importées suivent ces nouveaux noms.
- **Tout remplacer** ne garde que les pages du fichier. Les images absentes du
  fichier restent dans `images`.

Dans les deux cas, le wiki est d'abord sauvegardé dans `sauvegardes`.
Pour revenir en arrière, importez cette sauvegarde avec « Tout remplacer ». Ces
sauvegardes ne sont jamais supprimées automatiquement.

Une version récente de l'application ouvre et importe les bases des versions
précédentes, mais pas l'inverse : la version 0.6 ajoute à la base l'historique
des pages, et les versions 0.1 à 0.5 ne l'ouvrent plus ensuite.

Le fichier exporté est une base SQLite, lisible avec d'autres outils. Un
`wiki.db` copié à la main s'importe aussi, mais sans ses images.

## Base en ligne

Dans « Paramètres », l'interrupteur « Local / MySQL » permet d'utiliser une base
MySQL ou MariaDB sur un serveur à la place de celle du PC. Il faut une base vide, déjà
créée et réservée au wiki, et un utilisateur qui a tous les droits dessus :

```sql
CREATE DATABASE wiki;
CREATE USER 'argos'@'%' IDENTIFIED BY 'mot de passe à choisir';
GRANT ALL ON wiki.* TO 'argos'@'%';
```

L'application y crée ses tables à la première connexion. Si la base est vide et
que le PC contient des pages, elle propose de les y copier, avec leur historique
et leurs images. Les pages du PC ne sont jamais modifiées : ce sont deux wikis
séparés, sans synchronisation. Revenir à « Local » les affiche à nouveau.
L'export et l'import portent sur le wiki affiché.

- **Hors connexion.** Si le serveur ne répond pas, l'application le dit et
  propose de réessayer ou d'utiliser la base du PC. Elle ne change jamais de base
  toute seule. Si la connexion se coupe pendant l'édition, la page reste ouverte
  avec son texte.
- **Plusieurs PC.** Ils peuvent utiliser la même base en même temps. Si deux PC
  modifient la même page, le second en est averti avant d'enregistrer.
- **Images.** Elles sont enregistrées dans la base en ligne. Chaque PC en garde
  une copie dans `images-en-ligne`, téléchargée à l'affichage. La taille
  maximale d'une image dépend du réglage `max_allowed_packet` du serveur.
- **Chiffrement.** La connexion est chiffrée et le certificat du serveur est
  vérifié. Beaucoup de serveurs MySQL ont un certificat qu'ils ont créé
  eux-mêmes : choisir alors « Chiffrée, certificat non vérifié ».
- **Mot de passe.** Les réglages sont dans `connexion.json`. Le mot de
  passe y est chiffré par Windows : il est à saisir à nouveau sur un autre PC.

## Mettre à jour l'application

Dans « Paramètres », « Rechercher une mise à jour » regarde si une version plus
récente a été publiée sur GitHub. « Mettre à jour » la télécharge, vérifie le
fichier reçu, remplace l'exécutable là où il se trouve, sous le même nom, puis
relance l'application. Les pages et les réglages ne changent pas. Si quelque chose
échoue avant la fin, la version actuelle reste en place.

L'ancien exécutable devient un fichier `.ancien`, supprimé au redémarrage. Il faut
pouvoir écrire dans le dossier de l'application. Ce bouton existe depuis la version
0.10 : pour y passer, remplacer l'exécutable à la main une dernière fois.

### Revenir à une version précédente

En cas de souci avec une nouvelle version, « Paramètres », puis « Revenir à une
version précédente… » propose jusqu'à cinq versions plus anciennes. Celle qui est
choisie s'installe de la même façon qu'une mise à jour, et les pages ne changent
pas. « Rechercher une mise à jour » ramène ensuite à la dernière version.

Seules sont proposées les versions qui savent ouvrir le wiki actuel et qui ont le
bouton de mise à jour, donc à partir de la 0.10. Si l'application ne s'ouvre plus du
tout, télécharger le `.zip` d'une version précédente dans les
[releases](https://github.com/ARGOSkby/wiki-forum-rust/releases) et remplacer
l'exécutable à la main.

La recherche se fait sans compte : elle ne marche que si le dépôt GitHub est public.

## Compilation

Avec [Rust](https://rustup.rs) 1.95 ou plus récent :

```
cargo test
cargo build --release
```

L'exécutable se trouve ensuite dans `target/release`.

Les tests de la base en ligne ont besoin d'un serveur jetable, où ils créent des
bases sans les supprimer. Sans lui, ils ne vérifient rien :

```
docker run -d -e MYSQL_ROOT_PASSWORD=test -p 3306:3306 mysql:8.4
WIKI_TEST_MYSQL=root:test@127.0.0.1:3306 cargo test base
```

Le workflow « MySQL » les lance sur GitHub quand le stockage change.

## Publier une version

1. Changer `version` dans `Cargo.toml` si cette version a déjà été publiée.
2. Dans l'onglet Actions de GitHub, ouvrir « Publier une version » et cliquer
   sur « Run workflow ».

Le workflow attend que « Windows » ait testé et compilé ce commit de `main`, puis
crée la release avec un `.zip` qui contient seulement cet exécutable. Le bouton de
mise à jour a besoin du nom `wiki-forum-v<version>.zip` et du fichier
`wiki-forum.exe` : ne pas les changer.

## Organisation du code

| Fichier | Rôle |
|---|---|
| `src/base.rs` | Stockage et recherche |
| `src/base/moteur.rs` | Requêtes à SQLite ou à MySQL |
| `src/base/en_ligne.rs` | Connexion à MySQL, ses tables et ses images |
| `src/base/echange.rs` | Export et import dans un fichier |
| `src/markdown.rs` | Analyse et affichage du Markdown |
| `src/application.rs` | Interface |
| `src/emplacement.rs` | Dossier de la base du PC |
| `src/connexion.rs` | Choix de la base, gardé dans les réglages |
| `src/mise_a_jour.rs` | Recherche et installation d'une nouvelle version |
| `src/calendrier.rs` | Dates en français et choix d'un jour |
| `src/outils.rs` | Barres d'outils Markdown de l'éditeur |
| `src/images.rs` | Copie des images choisies dans l'éditeur |
| `src/apparence.rs` | Polices et couleurs d'origine |
| `src/couleurs.rs` | Couleurs choisies par l'utilisateur |
| `src/texte.rs` | Comparaison sans casse ni accents |

Le schéma existe en deux versions, pour SQLite dans `src/base.rs` et pour MySQL
dans `src/base/en_ligne.rs` : elles se modifient ensemble. Une nouvelle étape
demande aussi d'indiquer, dans `OUVERT_DEPUIS`, la version de l'application qui
l'apporte : on ne peut plus revenir aux versions d'avant, qui n'ouvriraient pas le wiki.
