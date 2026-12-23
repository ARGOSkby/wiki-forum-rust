# wiki-forum-rust

Application en Rust, à mi-chemin entre un wiki et un forum, pour Windows 11.
Cette première version contient le wiki : des pages en Markdown, classées par
catégories et par tags, avec une recherche.

## Utilisation

L'application tient dans un seul fichier, `wiki-forum.exe`, et n'installe rien.
Placez-le dans un dossier où vous pouvez écrire (Documents, clé USB…) et
lancez-le. Il crée à côté de lui un dossier `donnees` :

- `donnees/wiki.db` contient toutes les pages ;
- `donnees/images` accueille les images à afficher dans les pages, avec par
  exemple `![Mon chat](chat.png)`.

Pour déplacer ou sauvegarder le wiki, fermez l'application puis copiez
l'exécutable et le dossier `donnees` ensemble.

| Raccourci | Action |
|---|---|
| Ctrl+N | Nouvelle page |
| Ctrl+S | Enregistrer la page |
| Ctrl+F | Rechercher |

La recherche porte sur le titre, le contenu, la catégorie et les tags, sans
tenir compte des majuscules ni des accents. Une catégorie ou un tag se crée en
l'écrivant dans une page, et disparaît avec la dernière page qui l'utilise.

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
crée la release avec cet exécutable.

## Organisation du code

| Fichier | Rôle |
|---|---|
| `src/base.rs` | Stockage SQLite et recherche |
| `src/markdown.rs` | Analyse et affichage du Markdown |
| `src/application.rs` | Interface |
| `src/apparence.rs` | Polices et couleurs |
| `src/texte.rs` | Comparaison sans casse ni accents |

Le schéma de la base n'utilise que des types et contraintes présents aussi dans
MySQL, en vue d'un futur export en ligne.
