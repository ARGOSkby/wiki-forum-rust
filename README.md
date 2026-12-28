# wiki-forum-rust

Application en Rust, à mi-chemin entre un wiki et un forum, pour Windows 11.
Cette première version contient le wiki : des pages en Markdown, classées par
catégories et par tags, avec une recherche.

## Utilisation

L'application tient dans un seul fichier, `wiki-forum.exe`, et n'installe rien.
Placez-le dans un dossier où vous pouvez écrire (Documents, clé USB…) et
lancez-le. Il crée à côté de lui un dossier `donnees` :

- `donnees/wiki.db` contient toutes les pages ;
- `donnees/images` contient les images affichées dans les pages ;
- `donnees/sauvegardes` reçoit une copie du wiki avant chaque import.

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
maximum. Elles sont copiées dans `donnees/images`, puis affichées après la ligne
du curseur : l'original peut ensuite être déplacé ou supprimé. Dans le texte, une
image s'écrit `![Mon chat](chat.png)`. La retirer d'une page ne supprime pas sa
copie de `donnees/images`.

## Liens entre pages

`[[Titre de la page]]` crée un lien vers une autre page, sans tenir compte des
majuscules ni des accents. `[[Titre de la page|autre texte]]` affiche un autre
texte. Un lien rouge mène à une page qui n'existe pas encore : cliquer dessus la
crée avec ce titre.

En bas de chaque page, « Pages qui renvoient ici » donne la liste des pages qui
contiennent un lien vers elle. Renommer une page ne corrige pas les liens des
autres pages : ils deviennent rouges, et sont à modifier à la main.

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

Aucune version n'est supprimée automatiquement. L'historique disparaît quand on
supprime la page, et suit les pages dans les exports et les imports. Il ne garde
pas les images, seulement le texte.

## Exporter et importer

Le bouton « Paramètres », en haut à droite, ouvre une fenêtre avec un menu
déroulant pour importer ou exporter la base. L'export réunit tout le wiki, pages
et images, dans un seul fichier `.db`, pour le sauvegarder ou l'emporter sur un
autre PC. À l'import, deux choix :

- **Ajouter à mon wiki** garde toutes les pages actuelles. Une page identique
  n'est pas ajoutée deux fois. Si deux pages ont le même titre mais un contenu
  différent, celle du fichier est ajoutée sous le nom « Titre (importée) ».
- **Tout remplacer** ne garde que les pages du fichier. Les images absentes du
  fichier restent dans `donnees/images`.

Dans les deux cas, le wiki est d'abord sauvegardé dans `donnees/sauvegardes`.
Pour revenir en arrière, importez cette sauvegarde avec « Tout remplacer ». Ces
sauvegardes ne sont jamais supprimées automatiquement.

Une version récente de l'application ouvre et importe les bases des versions
précédentes, mais pas l'inverse : la version 0.6 ajoute à la base l'historique
des pages, et les versions 0.1 à 0.5 ne l'ouvrent plus ensuite.

Le fichier exporté est une base SQLite, lisible avec d'autres outils. Un
`wiki.db` copié à la main s'importe aussi, mais sans ses images.

## Compilation

Avec [Rust](https://rustup.rs) 1.95 ou plus récent :

```
cargo test
cargo build --release
```

L'exécutable se trouve ensuite dans `target/release`.

## Publier une version

1. Changer `version` dans `Cargo.toml` si cette version a déjà été publiée.
2. Dans l'onglet Actions de GitHub, ouvrir « Publier une version » et cliquer
   sur « Run workflow ».

Le workflow attend que « Windows » ait testé et compilé ce commit de `main`, puis
crée la release avec un `.zip` qui contient seulement cet exécutable.

## Organisation du code

| Fichier | Rôle |
|---|---|
| `src/base.rs` | Stockage SQLite et recherche |
| `src/base/echange.rs` | Export et import dans un fichier |
| `src/markdown.rs` | Analyse et affichage du Markdown |
| `src/application.rs` | Interface |
| `src/calendrier.rs` | Dates en français et choix d'un jour |
| `src/outils.rs` | Barres d'outils Markdown de l'éditeur |
| `src/images.rs` | Copie des images choisies dans l'éditeur |
| `src/apparence.rs` | Polices et couleurs |
| `src/texte.rs` | Comparaison sans casse ni accents |

Le schéma de la base n'utilise que des types et contraintes présents aussi dans
MySQL, en vue d'un futur export en ligne.
