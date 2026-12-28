//! Stockage des pages, dans un fichier SQLite ou dans une base MySQL distante.
//!
//! Les deux bases ont les mêmes tables. Les colonnes `cle` contiennent le nom
//! sans casse ni accents : leur unicité évite les doublons. `contenu_cle` est
//! le contenu écrit de la même façon, pour la recherche. Le schéma de la base
//! MySQL se trouve dans [`en_ligne`] : le modifier en même temps que celui-ci.

pub mod echange;
pub mod en_ligne;
mod moteur;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt, io,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, NaiveDate, Utc};
use moteur::{Ligne, Moteur, Valeur, valeurs};
use rusqlite::Connection;

use crate::{
    markdown,
    mise_a_jour::Numero,
    texte::{self, extrait, nettoyer, plier},
};

/// L'étape `n` fait passer le schéma de la version `n` à la version `n + 1`. Ne
/// jamais modifier une étape déjà publiée : des bases l'ont déjà suivie.
const MIGRATIONS: [&str; 3] = [
    "
CREATE TABLE categories (
    id   INTEGER PRIMARY KEY AUTOINCREMENT,
    nom  VARCHAR(200) NOT NULL,
    cle  VARCHAR(255) NOT NULL UNIQUE
);
CREATE TABLE tags (
    id   INTEGER PRIMARY KEY AUTOINCREMENT,
    nom  VARCHAR(200) NOT NULL,
    cle  VARCHAR(255) NOT NULL UNIQUE
);
CREATE TABLE pages (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    titre        VARCHAR(200) NOT NULL,
    cle          VARCHAR(255) NOT NULL UNIQUE,
    contenu      TEXT NOT NULL,
    contenu_cle  TEXT NOT NULL,
    categorie_id INTEGER REFERENCES categories(id),
    cree_le      BIGINT NOT NULL, -- secondes Unix, UTC
    modifie_le   BIGINT NOT NULL
);
CREATE INDEX pages_categorie ON pages(categorie_id);
CREATE INDEX pages_modifie ON pages(modifie_le);
CREATE TABLE page_tags (
    page_id INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (page_id, tag_id)
);
CREATE INDEX page_tags_tag ON page_tags(tag_id);
",
    // Jour d'une page journalière, NULL pour les autres pages. Un import peut
    // apporter une seconde page pour le même jour, d'où l'index non unique.
    "
ALTER TABLE pages ADD COLUMN jour DATE;
CREATE INDEX pages_jour ON pages(jour);
",
    // Anciennes versions des pages. La catégorie et les tags y sont écrits en
    // toutes lettres : ils peuvent avoir disparu du wiki depuis.
    "
CREATE TABLE versions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    page_id    INTEGER NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
    titre      VARCHAR(200) NOT NULL,
    contenu    TEXT NOT NULL,
    categorie  VARCHAR(200) NOT NULL, -- vide si la page n'en avait pas
    tags       TEXT NOT NULL, -- séparés par des virgules
    jour       DATE,
    modifie_le BIGINT NOT NULL -- date de cette version, et non de son remplacement
);
CREATE INDEX versions_page ON versions(page_id);
",
];
const VERSION_SCHEMA: i64 = MIGRATIONS.len() as i64;
/// Première version de l'application qui sait ouvrir chaque schéma.
const OUVERT_DEPUIS: [Numero; MIGRATIONS.len()] =
    [Numero([0, 1, 0]), Numero([0, 5, 0]), Numero([0, 6, 0])];

/// La plus ancienne version de l'application qui ouvre encore le wiki, qu'il
/// soit sur ce PC ou en ligne.
pub fn premiere_version_compatible() -> Numero {
    OUVERT_DEPUIS[MIGRATIONS.len() - 1].max(en_ligne::premiere_version_compatible())
}

pub const LONGUEUR_MAX_NOM: usize = 200;
pub const LIMITE_RESULTATS: usize = 200;
const LONGUEUR_EXTRAIT: usize = 180;

#[derive(Debug)]
pub enum Erreur {
    TitreVide,
    TitreDejaPris(String),
    NomTropLong(String),
    PageIntrouvable,
    /// La page a changé depuis que l'éditeur l'a lue.
    PageModifiee,
    VersionTropRecente,
    /// Le fichier à importer n'est pas une base du wiki, ou il est abîmé.
    FichierInvalide,
    /// L'export écraserait la base en cours d'utilisation.
    FichierDuWiki,
    /// Impossible de savoir quel dossier avait été choisi pour la base de ce PC.
    EmplacementIllisible(PathBuf),
    /// Le dossier choisi pour la base de ce PC ne la contient plus.
    WikiIntrouvable(PathBuf),
    /// Le wiki serait copié dans son propre dossier.
    DossierDuWiki,
    /// Le fichier choisi n'est pas une image que les pages savent afficher.
    ImageInvalide(String),
    ImageTropGrande {
        nom: String,
        largeur: u32,
        hauteur: u32,
        max: u32,
    },
    Fichier(PathBuf, io::Error),
    Sqlite(rusqlite::Error),
    Mysql(mysql::Error),
    /// La connexion à la base en ligne s'est fermée pendant un enregistrement.
    ConnexionPerdue,
    /// La base en ligne contient déjà cette table, d'un autre logiciel.
    BaseOccupee(String),
    /// Une colonne de la base ne contient pas ce qui est prévu.
    ValeurInattendue,
}

impl fmt::Display for Erreur {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TitreVide => write!(f, "Donnez un titre à la page."),
            Self::TitreDejaPris(titre) => {
                write!(f, "Une page s'appelle déjà « {titre} ». Choisissez un autre titre.")
            }
            Self::NomTropLong(nom) => {
                let debut: String = nom.chars().take(40).collect();
                write!(f, "« {debut}… » est trop long ({LONGUEUR_MAX_NOM} caractères au maximum).")
            }
            Self::PageIntrouvable => write!(f, "Cette page n'existe plus."),
            Self::PageModifiee => {
                write!(f, "Cette page a été modifiée ailleurs depuis que vous l'avez ouverte.")
            }
            Self::VersionTropRecente => {
                write!(f, "Cette base a été créée par une version plus récente de l'application.")
            }
            Self::FichierInvalide => {
                write!(f, "Ce fichier n'est pas une base du wiki, ou il est abîmé.")
            }
            Self::FichierDuWiki => {
                write!(
                    f,
                    "Ce fichier est la base que l'application garde sur ce PC. Choisissez-en un \
                     autre."
                )
            }
            Self::EmplacementIllisible(fichier) => {
                write!(
                    f,
                    "L'application ne sait plus dans quel dossier se trouve votre wiki, car {} est \
                     abîmé. Vos pages n'ont pas été modifiées. Si vous n'avez jamais changé de \
                     dossier, utilisez le dossier habituel. Sinon, choisissez celui de votre wiki.",
                    fichier.display()
                )
            }
            Self::WikiIntrouvable(dossier) => {
                write!(
                    f,
                    "Le wiki n'est plus dans {}. S'il se trouve sur une clé USB ou un autre \
                     disque, branchez-le, puis réessayez.",
                    dossier.display()
                )
            }
            Self::DossierDuWiki => {
                write!(
                    f,
                    "Ce dossier fait partie du wiki. Choisissez-en un autre, en dehors de lui."
                )
            }
            Self::ImageInvalide(nom) => {
                write!(
                    f,
                    "« {nom} » n'est pas une image utilisable. Choisissez une image PNG, JPEG, \
                     GIF ou WebP."
                )
            }
            Self::ImageTropGrande { nom, largeur, hauteur, max } => {
                write!(
                    f,
                    "« {nom} » est trop grande ({largeur} × {hauteur} pixels). Réduisez-la à \
                     {max} pixels de côté au maximum."
                )
            }
            Self::Fichier(chemin, e) => {
                write!(f, "Impossible de lire ou d'écrire {} : {e}", chemin.display())
            }
            Self::Sqlite(e) => write!(f, "Erreur de la base de données : {e}"),
            Self::Mysql(e) => f.write_str(&en_ligne::expliquer(e)),
            Self::ConnexionPerdue => {
                write!(f, "La connexion à la base en ligne a été coupée. Réessayez.")
            }
            Self::BaseOccupee(table) => {
                write!(
                    f,
                    "Cette base contient déjà une table « {table} » d'un autre logiciel. \
                     Choisissez une base vide, réservée au wiki."
                )
            }
            Self::ValeurInattendue => {
                write!(f, "La base contient une donnée que l'application ne comprend pas.")
            }
        }
    }
}

impl std::error::Error for Erreur {}

impl From<rusqlite::Error> for Erreur {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

impl From<mysql::Error> for Erreur {
    fn from(e: mysql::Error) -> Self {
        Self::Mysql(e)
    }
}

pub type Resultat<T> = Result<T, Erreur>;

/// Ce que l'utilisateur saisit dans l'éditeur.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saisie {
    pub titre: String,
    pub contenu: String,
    /// Vide si la page n'a pas de catégorie.
    pub categorie: String,
    pub tags: Vec<String>,
    /// Pour une page journalière.
    pub jour: Option<NaiveDate>,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub id: i64,
    pub titre: String,
    pub contenu: String,
    pub categorie: Option<Etiquette>,
    pub tags: Vec<Etiquette>,
    pub jour: Option<NaiveDate>,
    pub cree_le: DateTime<Utc>,
    pub modifie_le: DateTime<Utc>,
}

impl Page {
    pub fn saisie(&self) -> Saisie {
        Saisie {
            titre: self.titre.clone(),
            contenu: self.contenu.clone(),
            categorie: self.categorie.as_ref().map(|c| c.nom.clone()).unwrap_or_default(),
            tags: self.tags.iter().map(|t| t.nom.clone()).collect(),
            jour: self.jour,
        }
    }
}

/// Une page telle qu'elle était avant une modification.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub id: i64,
    pub saisie: Saisie,
    /// Date à laquelle cette version avait été enregistrée.
    pub modifie_le: DateTime<Utc>,
}

/// Une page dans une liste de résultats.
#[derive(Clone, Debug)]
pub struct Apercu {
    pub id: i64,
    pub titre: String,
    pub categorie: Option<Etiquette>,
    pub tags: Vec<Etiquette>,
    pub jour: Option<NaiveDate>,
    pub modifie_le: DateTime<Utc>,
    pub extrait: String,
}

/// Une catégorie ou un tag.
#[derive(Clone, Debug, PartialEq)]
pub struct Etiquette {
    pub id: i64,
    pub nom: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FiltreCategorie {
    #[default]
    Toutes,
    Sans,
    Une(i64),
}

/// Ordre des pages journalières.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Ordre {
    #[default]
    RecentesDAbord,
    AnciennesDAbord,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filtre {
    pub texte: String,
    pub categorie: FiltreCategorie,
    /// La page doit porter tous ces tags.
    pub tags: Vec<i64>,
    /// Seulement les pages journalières, triées par date.
    pub journal: Option<Ordre>,
}

/// Nombre de pages du wiki.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nombres {
    pub total: u32,
    pub sans_categorie: u32,
    pub journalieres: u32,
}

pub struct Base {
    moteur: Moteur,
}

impl Base {
    pub fn ouvrir(chemin: &Path) -> Resultat<Self> {
        Self::initialiser(Connection::open(chemin)?)
    }

    /// Base inutilisable, qui occupe la place de la vraie pendant qu'une
    /// longue opération s'en sert.
    pub fn absente() -> Resultat<Self> {
        Ok(Self { moteur: Moteur::Sqlite(Connection::open_in_memory()?) })
    }

    fn initialiser(mut connexion: Connection) -> Resultat<Self> {
        connexion.busy_timeout(Duration::from_secs(5))?;
        connexion.pragma_update(None, "foreign_keys", true)?;
        // Prend le verrou d'écriture avant de lire la version : deux fenêtres
        // ouvertes en même temps ne créeront pas le schéma deux fois.
        let tx = connexion.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |l| l.get(0))?;
        let etapes = usize::try_from(version).ok().and_then(|v| MIGRATIONS.get(v..));
        for etape in etapes.ok_or(Erreur::VersionTropRecente)? {
            tx.execute_batch(etape)?;
        }
        if version != VERSION_SCHEMA {
            tx.pragma_update(None, "user_version", VERSION_SCHEMA)?;
        }
        tx.commit()?;
        Ok(Self { moteur: Moteur::Sqlite(connexion) })
    }

    /// Exécute `f` sans qu'un autre PC puisse écrire entre-temps.
    pub fn en_une_fois<T>(&self, f: impl FnOnce() -> Resultat<T>) -> Resultat<T> {
        self.moteur.transaction(f)
    }

    /// Crée la page si `id` vaut `None`, la modifie sinon. Renvoie son id.
    /// L'ancien état d'une page modifiée rejoint son historique. Si elle change
    /// de titre, les liens qui y mènent suivent, dans toutes les pages.
    pub fn enregistrer(&mut self, id: Option<i64>, saisie: &Saisie) -> Resultat<i64> {
        self.enregistrer_depuis(id, saisie, None)
    }

    /// Comme [`Self::enregistrer`], mais échoue si la page ne correspond plus à
    /// `lue` : une autre fenêtre ou un autre PC l'a modifiée entre-temps.
    pub fn enregistrer_depuis(
        &mut self,
        id: Option<i64>,
        saisie: &Saisie,
        lue: Option<&Saisie>,
    ) -> Resultat<i64> {
        let (titre, cle) = titre_et_cle(&saisie.titre)?;
        let moteur = &self.moteur;
        moteur.transaction_si(|| {
            let homonyme: Option<String> = moteur.valeur(
                "SELECT titre FROM pages WHERE cle = ? AND id <> ?",
                valeurs![&cle, id.unwrap_or(0)],
            )?;
            if let Some(homonyme) = homonyme {
                return Err(Erreur::TitreDejaPris(homonyme));
            }

            let maintenant = Utc::now().timestamp();
            let ancienne = id.map(|id| lire_page(moteur, id)).transpose()?;
            if let (Some(ancienne), Some(lue)) = (&ancienne, lue) {
                let actuelle = ancienne.saisie();
                // Déjà enregistrée, si seule la réponse du serveur s'est perdue.
                if actuelle != *lue && actuelle != *saisie {
                    return Err(Erreur::PageModifiee);
                }
            }
            let mut contenu = saisie.contenu.clone();
            if let Some(ancienne) = &ancienne {
                let ancienne_cle = plier(&ancienne.titre);
                if ancienne_cle != cle {
                    renommer_liens(moteur, ancienne.id, &ancienne_cle, &titre)?;
                    // La page peut contenir un lien vers elle-même.
                    contenu = markdown::renommer_liens(&contenu, &ancienne_cle, &titre)
                        .unwrap_or(contenu);
                }
            }
            let contenu_cle = plier(&contenu);
            let id = match id {
                None => moteur.inserer(
                    "INSERT INTO pages
                         (titre, cle, contenu, contenu_cle, jour, cree_le, modifie_le)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                    valeurs![titre, cle, contenu, contenu_cle, saisie.jour, maintenant, maintenant],
                )?,
                Some(id) => {
                    moteur.executer(
                        "UPDATE pages SET titre = ?, cle = ?, contenu = ?, contenu_cle = ?,
                                          categorie_id = NULL, jour = ?, modifie_le = ?
                         WHERE id = ?",
                        valeurs![titre, cle, contenu, contenu_cle, saisie.jour, maintenant, id],
                    )?;
                    moteur.executer("DELETE FROM page_tags WHERE page_id = ?", valeurs![id])?;
                    // Avant de rattacher les étiquettes : la seule page d'une
                    // catégorie peut ainsi en corriger la casse ou les accents.
                    supprimer_etiquettes_inutilisees(moteur)?;
                    id
                }
            };

            rattacher(moteur, id, &saisie.categorie, &saisie.tags)?;
            if let Some(ancienne) = ancienne {
                let saisie = ancienne.saisie();
                // Enregistrer sans rien changer n'encombre pas l'historique, et
                // la page garde sa date.
                if saisie == lire_page(moteur, id)?.saisie() {
                    return Ok((id, false));
                }
                ajouter_versions(moteur, [(id, &saisie, ancienne.modifie_le)])?;
            }
            Ok((id, true))
        })
    }

    /// Anciennes versions d'une page, de la plus récente à la plus ancienne.
    pub fn versions(&self, page: i64) -> Resultat<Vec<Version>> {
        let lignes = self.moteur.lignes(
            "SELECT page_id, id, titre, contenu, categorie, tags, jour, modifie_le
             FROM versions WHERE page_id = ? ORDER BY id DESC",
            valeurs![page],
        )?;
        lignes.into_iter().map(|l| Ok(version(l)?.1)).collect()
    }

    /// Remet une page dans l'état d'une ancienne version. Son état actuel
    /// rejoint l'historique. Elle garde son titre ou son jour actuel si, depuis,
    /// une autre page a pris l'ancien.
    pub fn restaurer(&mut self, page: i64, version: &Version) -> Resultat<()> {
        let actuelle = self.lire(page)?;
        let mut saisie = version.saisie.clone();
        let titre_pris: Option<i64> = self.moteur.valeur(
            "SELECT id FROM pages WHERE cle = ? AND id <> ? LIMIT 1",
            valeurs![plier(&saisie.titre), page],
        )?;
        if titre_pris.is_some() {
            saisie.titre = actuelle.titre;
        }
        let jour_pris: Option<i64> = self.moteur.valeur(
            "SELECT id FROM pages WHERE jour = ? AND id <> ? LIMIT 1",
            valeurs![saisie.jour, page],
        )?;
        if jour_pris.is_some() {
            saisie.jour = actuelle.jour;
        }
        self.enregistrer(Some(page), &saisie)?;
        Ok(())
    }

    pub fn supprimer(&mut self, id: i64) -> Resultat<()> {
        self.moteur.transaction(|| {
            self.moteur.executer("DELETE FROM pages WHERE id = ?", valeurs![id])?;
            supprimer_etiquettes_inutilisees(&self.moteur)
        })
    }

    pub fn lire(&self, id: i64) -> Resultat<Page> {
        lire_page(&self.moteur, id)
    }

    /// Page journalière de ce jour. S'il y en a plusieurs, la première ajoutée.
    pub fn page_du_jour(&self, jour: NaiveDate) -> Resultat<Option<i64>> {
        let sql = "SELECT id FROM pages WHERE jour = ? ORDER BY id LIMIT 1";
        self.moteur.valeur(sql, valeurs![jour])
    }

    /// Page portant ce titre, sans tenir compte de la casse ni des accents.
    pub fn page_titree(&self, titre: &str) -> Resultat<Option<i64>> {
        self.moteur.valeur("SELECT id FROM pages WHERE cle = ?", valeurs![texte::cle(titre)])
    }

    /// Clés des titres de toutes les pages.
    pub fn cles(&self) -> Resultat<HashSet<String>> {
        self.moteur.colonne("SELECT cle FROM pages")
    }

    /// Id et titre des autres pages qui contiennent un lien vers celle-ci : par
    /// ordre alphabétique, puis les pages journalières, des plus récentes aux
    /// plus anciennes.
    pub fn renvois(&self, page: &Page) -> Resultat<Vec<(i64, String)>> {
        let cle = texte::cle(&page.titre);
        let lignes = self.moteur.lignes(
            "SELECT id, titre, contenu FROM pages WHERE id <> ? AND instr(contenu, '[[') > 0
             ORDER BY jour IS NOT NULL, jour DESC, cle",
            valeurs![page.id],
        )?;
        let mut renvois = Vec::new();
        for mut ligne in lignes {
            let contenu: String = ligne.lire(2)?;
            if markdown::pages_liees(&contenu).contains(&cle) {
                renvois.push((ligne.lire(0)?, ligne.lire(1)?));
            }
        }
        Ok(renvois)
    }

    /// Jours qui ont une page journalière.
    pub fn jours(&self) -> Resultat<BTreeSet<NaiveDate>> {
        self.moteur.colonne("SELECT jour FROM pages WHERE jour IS NOT NULL")
    }

    /// Pages correspondant au filtre. Chaque mot cherché doit figurer dans le
    /// titre, le contenu, la catégorie ou un tag. Les pages dont le titre
    /// contient le plus de mots viennent d'abord, puis les plus récentes. Les
    /// pages journalières, elles, suivent toujours l'ordre de leurs dates.
    pub fn rechercher(&self, filtre: &Filtre) -> Resultat<Vec<Apercu>> {
        let mots: Vec<String> =
            plier(&filtre.texte).split_whitespace().take(16).map(str::to_owned).collect();

        let mut conditions = vec!["1 = 1".to_owned()];
        let mut valeurs: Vec<Valeur> = Vec::new();
        for mot in &mots {
            conditions.push(
                "(instr(p.cle, ?) > 0 OR instr(p.contenu_cle, ?) > 0 OR instr(c.cle, ?) > 0
                  OR EXISTS (SELECT 1 FROM page_tags pt JOIN tags t ON t.id = pt.tag_id
                             WHERE pt.page_id = p.id AND instr(t.cle, ?) > 0))"
                    .to_owned(),
            );
            valeurs.extend(std::iter::repeat_n(Valeur::from(mot), 4));
        }
        match filtre.categorie {
            FiltreCategorie::Toutes => {}
            FiltreCategorie::Sans => conditions.push("p.categorie_id IS NULL".into()),
            FiltreCategorie::Une(id) => conditions.push(format!("p.categorie_id = {id}")),
        }
        for tag in &filtre.tags {
            conditions.push(format!(
                "EXISTS (SELECT 1 FROM page_tags WHERE page_id = p.id AND tag_id = {tag})"
            ));
        }
        if filtre.journal.is_some() {
            conditions.push("p.jour IS NOT NULL".into());
        }
        let tri = match filtre.journal {
            Some(Ordre::RecentesDAbord) => "p.jour DESC, p.id DESC".to_owned(),
            Some(Ordre::AnciennesDAbord) => "p.jour, p.id".to_owned(),
            None if mots.is_empty() => "p.modifie_le DESC, p.id DESC".to_owned(),
            None => {
                valeurs.extend(mots.iter().map(Valeur::from));
                let score = vec!["(instr(p.cle, ?) > 0)"; mots.len()].join(" + ");
                format!("{score} DESC, p.modifie_le DESC, p.id DESC")
            }
        };
        let sql = format!(
            "SELECT p.id, p.titre, p.contenu, c.id, c.nom, p.modifie_le, p.jour
             FROM pages p LEFT JOIN categories c ON c.id = p.categorie_id
             WHERE {} ORDER BY {tri} LIMIT {LIMITE_RESULTATS}",
            conditions.join(" AND "),
        );

        let mut apercus = Vec::new();
        for mut l in self.moteur.lignes(&sql, valeurs)? {
            let contenu: String = l.lire(2)?;
            apercus.push(Apercu {
                id: l.lire(0)?,
                titre: l.lire(1)?,
                categorie: categorie(&mut l, 3)?,
                tags: Vec::new(),
                jour: l.lire(6)?,
                modifie_le: date(l.lire(5)?),
                extrait: extrait(&markdown::texte_brut(&contenu), &mots, LONGUEUR_EXTRAIT),
            });
        }
        if !apercus.is_empty() {
            let ids: Vec<String> = apercus.iter().map(|a| a.id.to_string()).collect();
            let mut tags = lire_tags(
                &self.moteur,
                &format!("WHERE pt.page_id IN ({})", ids.join(", ")),
                vec![],
            )?;
            for apercu in &mut apercus {
                apercu.tags = tags.remove(&apercu.id).unwrap_or_default();
            }
        }
        Ok(apercus)
    }

    /// Catégories existantes, avec leur nombre de pages.
    pub fn categories(&self) -> Resultat<Vec<(Etiquette, u32)>> {
        self.etiquettes(
            "SELECT c.id, c.nom, COUNT(*) FROM categories c JOIN pages p ON p.categorie_id = c.id
             GROUP BY c.id, c.nom, c.cle ORDER BY c.cle",
        )
    }

    /// Tags existants, avec leur nombre de pages.
    pub fn tags(&self) -> Resultat<Vec<(Etiquette, u32)>> {
        self.etiquettes(
            "SELECT t.id, t.nom, COUNT(*) FROM tags t JOIN page_tags pt ON pt.tag_id = t.id
             GROUP BY t.id, t.nom, t.cle ORDER BY t.cle",
        )
    }

    pub fn compter(&self) -> Resultat<Nombres> {
        let mut ligne = self
            .moteur
            .ligne(
                "SELECT COUNT(*), COUNT(*) - COUNT(categorie_id), COUNT(jour) FROM pages",
                vec![],
            )?
            .ok_or(Erreur::ValeurInattendue)?;
        Ok(Nombres {
            total: ligne.lire(0)?,
            sans_categorie: ligne.lire(1)?,
            journalieres: ligne.lire(2)?,
        })
    }

    fn etiquettes(&self, sql: &str) -> Resultat<Vec<(Etiquette, u32)>> {
        let lignes = self.moteur.lignes(sql, vec![])?;
        lignes
            .into_iter()
            .map(|mut l| Ok((Etiquette { id: l.lire(0)?, nom: l.lire(1)? }, l.lire(2)?)))
            .collect()
    }
}

/// Pages complètes, à la suite desquelles une condition peut être ajoutée.
const LIRE_PAGES: &str = "
SELECT p.id, p.titre, p.contenu, c.id, c.nom, p.cree_le, p.modifie_le, p.jour
FROM pages p LEFT JOIN categories c ON c.id = p.categorie_id";

fn page(mut l: Ligne) -> Resultat<Page> {
    Ok(Page {
        id: l.lire(0)?,
        titre: l.lire(1)?,
        contenu: l.lire(2)?,
        categorie: categorie(&mut l, 3)?,
        tags: Vec::new(),
        jour: l.lire(7)?,
        cree_le: date(l.lire(5)?),
        modifie_le: date(l.lire(6)?),
    })
}

fn lire_page(moteur: &Moteur, id: i64) -> Resultat<Page> {
    let ligne = moteur.ligne(&format!("{LIRE_PAGES} WHERE p.id = ?"), valeurs![id])?;
    let page = page(ligne.ok_or(Erreur::PageIntrouvable)?)?;
    let mut tags = lire_tags(moteur, "WHERE pt.page_id = ?", valeurs![id])?;
    Ok(Page { tags: tags.remove(&id).unwrap_or_default(), ..page })
}

/// Toutes les pages, sans leur historique.
fn lire_pages(moteur: &Moteur) -> Resultat<Vec<Page>> {
    let mut tags = lire_tags(moteur, "", vec![])?;
    let lignes = moteur.lignes(&format!("{LIRE_PAGES} ORDER BY p.id"), vec![])?;
    lignes
        .into_iter()
        .map(|l| {
            let page = page(l)?;
            Ok(Page { tags: tags.remove(&page.id).unwrap_or_default(), ..page })
        })
        .collect()
}

/// Tags de chaque page, par ordre alphabétique.
fn lire_tags(
    moteur: &Moteur,
    condition: &str,
    valeurs: Vec<Valeur>,
) -> Resultat<HashMap<i64, Vec<Etiquette>>> {
    let sql = format!(
        "SELECT pt.page_id, t.id, t.nom FROM page_tags pt JOIN tags t ON t.id = pt.tag_id
         {condition} ORDER BY t.cle"
    );
    let mut tags: HashMap<i64, Vec<Etiquette>> = HashMap::new();
    for mut l in moteur.lignes(&sql, valeurs)? {
        tags.entry(l.lire(0)?).or_default().push(Etiquette { id: l.lire(1)?, nom: l.lire(2)? });
    }
    Ok(tags)
}

/// Une ancienne version et l'id de sa page.
fn version(mut l: Ligne) -> Resultat<(i64, Version)> {
    let tags: String = l.lire(5)?;
    let version = Version {
        id: l.lire(1)?,
        saisie: Saisie {
            titre: l.lire(2)?,
            contenu: l.lire(3)?,
            categorie: l.lire(4)?,
            tags: separer_tags(&tags),
            jour: l.lire(6)?,
        },
        modifie_le: date(l.lire(7)?),
    };
    Ok((l.lire(0)?, version))
}

/// Anciennes versions de toutes les pages, dans l'ordre où elles ont été
/// remplacées.
fn lire_versions(moteur: &Moteur) -> Resultat<HashMap<i64, Vec<Version>>> {
    let lignes = moteur.lignes(
        "SELECT page_id, id, titre, contenu, categorie, tags, jour, modifie_le
         FROM versions ORDER BY id",
        vec![],
    )?;
    let mut versions: HashMap<i64, Vec<Version>> = HashMap::new();
    for ligne in lignes {
        let (page, version) = version(ligne)?;
        versions.entry(page).or_default().push(version);
    }
    Ok(versions)
}

/// Chaque version est précédée de l'id de sa page et suivie de sa date.
fn ajouter_versions<'a>(
    moteur: &Moteur,
    versions: impl IntoIterator<Item = (i64, &'a Saisie, DateTime<Utc>)>,
) -> Resultat<()> {
    let lignes = versions.into_iter().map(|(page, saisie, modifie_le)| {
        valeurs![
            page,
            &saisie.titre,
            &saisie.contenu,
            &saisie.categorie,
            saisie.tags.join(", "),
            saisie.jour,
            modifie_le.timestamp()
        ]
    });
    moteur.inserer_lot(
        "INSERT INTO versions (page_id, titre, contenu, categorie, tags, jour, modifie_le)",
        lignes.collect(),
    )
}

/// Corrige les liens vers la page `renommee` dans toutes les autres. Leur ancien
/// contenu rejoint l'historique, mais elles gardent leur date : sinon, elles
/// passeraient devant les pages que l'utilisateur vient vraiment de modifier.
fn renommer_liens(moteur: &Moteur, renommee: i64, ancienne_cle: &str, titre: &str) -> Resultat<()> {
    let lignes = moteur.lignes(
        "SELECT id, contenu FROM pages WHERE id <> ? AND instr(contenu, '[[') > 0",
        valeurs![renommee],
    )?;
    for mut ligne in lignes {
        let contenu: String = ligne.lire(1)?;
        let Some(corrige) = markdown::renommer_liens(&contenu, ancienne_cle, titre) else {
            continue;
        };
        let page = lire_page(moteur, ligne.lire(0)?)?;
        ajouter_versions(moteur, [(page.id, &page.saisie(), page.modifie_le)])?;
        let contenu_cle = plier(&corrige);
        moteur.executer(
            "UPDATE pages SET contenu = ?, contenu_cle = ? WHERE id = ?",
            valeurs![corrige, contenu_cle, page.id],
        )?;
    }
    Ok(())
}

/// Tags écrits à la suite, séparés par des virgules.
pub fn separer_tags(tags: &str) -> Vec<String> {
    tags.split(',').map(nettoyer).filter(|t| !t.is_empty()).collect()
}

/// Titre tel qu'il sera enregistré, et sa clé.
fn titre_et_cle(titre: &str) -> Resultat<(String, String)> {
    let titre = nettoyer(titre);
    let cle = plier(&titre);
    if cle.is_empty() {
        return Err(Erreur::TitreVide);
    }
    verifier_longueur(&titre)?;
    Ok((titre, cle))
}

fn verifier_longueur(nom: &str) -> Resultat<()> {
    if nom.chars().count() > LONGUEUR_MAX_NOM {
        return Err(Erreur::NomTropLong(nom.to_owned()));
    }
    Ok(())
}

/// Id de chaque ligne de la table d'après sa clé.
fn ids_par_cle(moteur: &Moteur, table: &str) -> Resultat<HashMap<String, i64>> {
    let lignes = moteur.lignes(&format!("SELECT cle, id FROM {table}"), vec![])?;
    lignes.into_iter().map(|mut l| Ok((l.lire(0)?, l.lire(1)?))).collect()
}

/// Id de la catégorie ou du tag portant ce nom, créé au besoin. `None` si le
/// nom est vide.
fn etiquette(moteur: &Moteur, table: &str, nom: &str) -> Resultat<Option<i64>> {
    let nom = nettoyer(nom);
    let cle = plier(&nom);
    if cle.is_empty() {
        return Ok(None);
    }
    verifier_longueur(&nom)?;
    let existant =
        moteur.valeur(&format!("SELECT id FROM {table} WHERE cle = ?"), valeurs![&cle])?;
    if existant.is_some() {
        return Ok(existant);
    }
    moteur
        .inserer(&format!("INSERT INTO {table} (nom, cle) VALUES (?, ?)"), valeurs![nom, cle])
        .map(Some)
}

/// Donne sa catégorie et ses tags à une page qui n'en a pas encore.
fn rattacher(moteur: &Moteur, page: i64, categorie: &str, tags: &[String]) -> Resultat<()> {
    if let Some(categorie) = etiquette(moteur, "categories", categorie)? {
        moteur.executer(
            "UPDATE pages SET categorie_id = ? WHERE id = ?",
            valeurs![categorie, page],
        )?;
    }
    // Un même tag peut être écrit deux fois.
    let mut ids = BTreeSet::new();
    for tag in tags {
        ids.extend(etiquette(moteur, "tags", tag)?);
    }
    let lignes = ids.into_iter().map(|tag| valeurs![page, tag]).collect();
    moteur.inserer_lot("INSERT INTO page_tags (page_id, tag_id)", lignes)
}

fn supprimer_etiquettes_inutilisees(moteur: &Moteur) -> Resultat<()> {
    moteur.executer(
        "DELETE FROM categories WHERE NOT EXISTS
             (SELECT 1 FROM pages WHERE categorie_id = categories.id)",
        vec![],
    )?;
    moteur.executer(
        "DELETE FROM tags WHERE NOT EXISTS
             (SELECT 1 FROM page_tags WHERE tag_id = tags.id)",
        vec![],
    )
}

fn categorie(ligne: &mut Ligne, colonne: usize) -> Resultat<Option<Etiquette>> {
    Ok(match ligne.lire(colonne)? {
        Some(id) => Some(Etiquette { id, nom: ligne.lire(colonne + 1)? }),
        None => None,
    })
}

fn date(secondes: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(secondes, 0).unwrap_or_default()
}

/// Crée une base telle que la laissait la version 0.4 de l'application.
#[cfg(test)]
fn creer_version_1(chemin: &Path) {
    let connexion = Connection::open(chemin).unwrap();
    connexion.execute_batch(MIGRATIONS[0]).unwrap();
    connexion
        .execute_batch(
            "INSERT INTO categories (nom, cle) VALUES ('Cat', 'cat');
             INSERT INTO pages
                 (titre, cle, contenu, contenu_cle, categorie_id, cree_le, modifie_le)
             VALUES ('Été', 'ete', 'texte', 'texte', 1, 1000, 2000);
             PRAGMA user_version = 1;",
        )
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modification_faite_ailleurs() {
        let mut b = base();
        let avant = saisie("A", "avant", "Cat", &["x"]);
        let id = b.enregistrer(None, &avant).unwrap();
        let lue = b.lire(id).unwrap().saisie();
        let (la_leur, la_mienne) =
            (saisie("A", "la leur", "Cat", &["x"]), saisie("A", "la mienne", "Cat", &["x"]));
        b.enregistrer_depuis(Some(id), &la_leur, Some(&lue)).unwrap();
        let resultat = b.enregistrer_depuis(Some(id), &la_mienne, Some(&lue));
        assert!(matches!(resultat, Err(Erreur::PageModifiee)));
        assert_eq!(b.lire(id).unwrap().contenu, "la leur");
        // Réessayer un enregistrement qui avait réussi ne pose pas de problème.
        b.enregistrer_depuis(Some(id), &la_leur, Some(&lue)).unwrap();

        // Remplacer quand même garde l'autre version dans l'historique.
        b.enregistrer_depuis(Some(id), &la_mienne, None).unwrap();
        let contenus: Vec<_> =
            b.versions(id).unwrap().into_iter().map(|v| v.saisie.contenu).collect();
        assert_eq!(contenus, ["la leur", "avant"]);
    }

    /// Une base vide, en ligne si un serveur est prévu pour les tests.
    fn base() -> Base {
        en_ligne::tests::base()
            .unwrap_or_else(|| Base::initialiser(Connection::open_in_memory().unwrap()).unwrap())
    }

    fn saisie(titre: &str, contenu: &str, categorie: &str, tags: &[&str]) -> Saisie {
        Saisie {
            titre: titre.into(),
            contenu: contenu.into(),
            categorie: categorie.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            jour: None,
        }
    }

    fn jour(texte: &str) -> NaiveDate {
        texte.parse().unwrap()
    }

    fn titres(base: &Base, filtre: &Filtre) -> Vec<String> {
        base.rechercher(filtre).unwrap().into_iter().map(|a| a.titre).collect()
    }

    fn chercher(base: &Base, texte: &str) -> Vec<String> {
        titres(base, &Filtre { texte: texte.into(), ..Default::default() })
    }

    fn noms(etiquettes: Vec<(Etiquette, u32)>) -> Vec<(String, u32)> {
        etiquettes.into_iter().map(|(e, n)| (e.nom, n)).collect()
    }

    #[test]
    fn creer_lire_modifier_supprimer() {
        let mut b = base();
        let id = b
            .enregistrer(None, &saisie("  Ma   page ", "# Salut", "Cuisine", &["facile", "Été"]))
            .unwrap();
        let page = b.lire(id).unwrap();
        assert_eq!(page.titre, "Ma page");
        assert_eq!(page.contenu, "# Salut");
        assert_eq!(page.categorie.unwrap().nom, "Cuisine");
        let tags: Vec<_> = page.tags.into_iter().map(|t| t.nom).collect();
        assert_eq!(tags, ["Été", "facile"]);

        assert_eq!(b.enregistrer(Some(id), &saisie("Autre", "x", "", &[])).unwrap(), id);
        let page = b.lire(id).unwrap();
        assert_eq!((page.titre.as_str(), page.categorie, page.tags.len()), ("Autre", None, 0));

        b.supprimer(id).unwrap();
        assert!(matches!(b.lire(id), Err(Erreur::PageIntrouvable)));
        assert!(matches!(
            b.enregistrer(Some(id), &saisie("Autre", "x", "", &[])),
            Err(Erreur::PageIntrouvable)
        ));
    }

    #[test]
    fn titre_obligatoire_unique_et_limite() {
        let mut b = base();
        assert!(matches!(b.enregistrer(None, &saisie("  ", "", "", &[])), Err(Erreur::TitreVide)));
        let id = b.enregistrer(None, &saisie("Été", "", "", &[])).unwrap();
        assert!(matches!(
            b.enregistrer(None, &saisie("ete", "", "", &[])),
            Err(Erreur::TitreDejaPris(t)) if t == "Été"
        ));
        // Une page n'est pas en conflit avec elle-même.
        b.enregistrer(Some(id), &saisie("ÉTÉ", "", "", &[])).unwrap();
        assert!(matches!(
            b.enregistrer(None, &saisie(&"a".repeat(201), "", "", &[])),
            Err(Erreur::NomTropLong(_))
        ));
    }

    #[test]
    fn un_echec_ne_modifie_rien() {
        let mut b = base();
        let id = b.enregistrer(None, &saisie("A", "avant", "Cat", &["t"])).unwrap();
        let trop_long = "x".repeat(201);
        assert!(b.enregistrer(Some(id), &saisie("B", "après", "", &[&trop_long])).is_err());
        let page = b.lire(id).unwrap();
        assert_eq!((page.titre.as_str(), page.contenu.as_str()), ("A", "avant"));
        assert_eq!((page.categorie.unwrap().nom.as_str(), page.tags.len()), ("Cat", 1));
    }

    #[test]
    fn etiquettes_partagees_puis_nettoyees() {
        let mut b = base();
        let a = b.enregistrer(None, &saisie("A", "", "Recettes", &["Été", "ete"])).unwrap();
        let c = b.enregistrer(None, &saisie("C", "", "recettes", &["ÉTÉ", "vite"])).unwrap();
        assert_eq!(noms(b.categories().unwrap()), [("Recettes".into(), 2)]);
        assert_eq!(noms(b.tags().unwrap()), [("Été".into(), 2), ("vite".into(), 1)]);

        b.supprimer(a).unwrap();
        // Désormais seule, la page peut corriger le nom de sa catégorie.
        b.enregistrer(Some(c), &saisie("C", "", "RECETTES", &["Été"])).unwrap();
        assert_eq!(noms(b.categories().unwrap()), [("RECETTES".into(), 1)]);
        assert_eq!(noms(b.tags().unwrap()), [("Été".into(), 1)]);
    }

    #[test]
    fn recherche_partout_sans_accents() {
        let mut b = base();
        b.enregistrer(None, &saisie("Crème brûlée", "Du sucre", "Desserts", &["fête"])).unwrap();
        b.enregistrer(None, &saisie("Courses", "crème et sucre", "", &[])).unwrap();

        // Le titre l'emporte sur la page plus récente.
        assert_eq!(chercher(&b, "CREME"), ["Crème brûlée", "Courses"]);
        assert_eq!(chercher(&b, "sucre fete"), ["Crème brûlée"]);
        assert_eq!(chercher(&b, "dessert"), ["Crème brûlée"]);
        assert_eq!(chercher(&b, "absent"), [""; 0]);
        // Les caractères spéciaux de SQL sont cherchés tels quels.
        assert_eq!(chercher(&b, "%"), [""; 0]);
        assert_eq!(chercher(&b, "' OR 1=1 --"), [""; 0]);
        assert_eq!(chercher(&b, "   ").len(), 2);
    }

    #[test]
    fn filtres_combines() {
        let mut b = base();
        b.enregistrer(None, &saisie("A", "mot", "Cat", &["x", "y"])).unwrap();
        b.enregistrer(None, &saisie("B", "mot", "Cat", &["x"])).unwrap();
        b.enregistrer(None, &saisie("C", "mot", "", &["x"])).unwrap();
        let cat = FiltreCategorie::Une(b.categories().unwrap()[0].0.id);
        let tags: Vec<i64> = b.tags().unwrap().iter().map(|(t, _)| t.id).collect();

        let f = |categorie, tags: &[i64]| Filtre {
            texte: "mot".into(),
            categorie,
            tags: tags.to_vec(),
            journal: None,
        };
        assert_eq!(titres(&b, &f(cat, &[])), ["B", "A"]);
        assert_eq!(titres(&b, &f(cat, &tags)), ["A"]);
        assert_eq!(titres(&b, &f(FiltreCategorie::Sans, &tags[..1])), ["C"]);
        assert_eq!(b.compter().unwrap(), Nombres { total: 3, sans_categorie: 1, journalieres: 0 });
    }

    #[test]
    fn pages_journalieres_triees_par_date() {
        let mut b = base();
        // Créées dans le désordre, avec un changement d'année.
        let mut ids = Vec::new();
        for (titre, date) in [("B", "2026-12-31"), ("C", "2027-01-02"), ("A", "2026-02-10")] {
            let saisie = Saisie { jour: Some(jour(date)), ..saisie(titre, "mot", "", &[]) };
            ids.push(b.enregistrer(None, &saisie).unwrap());
        }
        b.enregistrer(None, &saisie("Mot", "", "", &[])).unwrap();

        let journal = |ordre, texte: &str| Filtre {
            texte: texte.into(),
            journal: Some(ordre),
            ..Filtre::default()
        };
        assert_eq!(titres(&b, &journal(Ordre::RecentesDAbord, "")), ["C", "B", "A"]);
        assert_eq!(titres(&b, &journal(Ordre::AnciennesDAbord, "")), ["A", "B", "C"]);
        // Une recherche garde l'ordre des dates.
        assert_eq!(titres(&b, &journal(Ordre::AnciennesDAbord, "mot")), ["A", "B", "C"]);
        // Les autres listes contiennent aussi les pages journalières.
        assert_eq!(chercher(&b, "").len(), 4);
        assert_eq!(b.compter().unwrap().journalieres, 3);
        let dates = ["2026-02-10", "2026-12-31", "2027-01-02"].map(jour);
        assert_eq!(b.jours().unwrap(), BTreeSet::from(dates));

        assert_eq!(b.page_du_jour(jour("2026-12-31")).unwrap(), Some(ids[0]));
        assert_eq!(b.page_du_jour(jour("2026-12-30")).unwrap(), None);
        // Modifier une page peut changer son jour, ou le retirer.
        let deplacee = Saisie { jour: Some(jour("2026-12-30")), ..saisie("B", "", "", &[]) };
        b.enregistrer(Some(ids[0]), &deplacee).unwrap();
        assert_eq!(b.lire(ids[0]).unwrap().jour, Some(jour("2026-12-30")));
        b.enregistrer(Some(ids[0]), &saisie("B", "", "", &[])).unwrap();
        assert_eq!(b.lire(ids[0]).unwrap().jour, None);
        assert_eq!(b.compter().unwrap().journalieres, 2);
    }

    #[test]
    fn historique_et_restauration() {
        let mut b = base();
        let id = b.enregistrer(None, &saisie("A", "un", "Cat", &["x", "y"])).unwrap();
        assert_eq!(b.versions(id).unwrap(), []);
        // Enregistrer sans rien changer n'ajoute pas de version et garde la date.
        b.moteur.executer("UPDATE pages SET modifie_le = 1000", vec![]).unwrap();
        b.enregistrer(Some(id), &saisie(" A ", "un", "Cat", &["y", "x"])).unwrap();
        assert_eq!(b.versions(id).unwrap(), []);
        assert_eq!(b.lire(id).unwrap().modifie_le.timestamp(), 1000);

        b.enregistrer(Some(id), &saisie("B", "deux", "", &[])).unwrap();
        b.enregistrer(Some(id), &saisie("B", "trois", "", &[])).unwrap();
        let versions = b.versions(id).unwrap();
        let contenus: Vec<_> = versions.iter().map(|v| v.saisie.contenu.as_str()).collect();
        assert_eq!(contenus, ["deux", "un"]);
        assert_eq!(versions[1].saisie, saisie("A", "un", "Cat", &["x", "y"]));
        assert_eq!(versions[1].modifie_le.timestamp(), 1000);
        // Un enregistrement refusé n'ajoute pas de version.
        assert!(b.enregistrer(Some(id), &saisie("", "quatre", "", &[])).is_err());
        assert_eq!(b.versions(id).unwrap().len(), 2);

        // La catégorie et les tags, disparus entre-temps, reviennent aussi.
        b.restaurer(id, &versions[1]).unwrap();
        assert_eq!(b.lire(id).unwrap().saisie(), versions[1].saisie);
        assert_eq!(chercher(&b, "un"), ["A"]);
        let apres = b.versions(id).unwrap();
        assert_eq!((apres.len(), apres[0].saisie.contenu.as_str()), (3, "trois"));

        // L'historique disparaît avec sa page.
        b.supprimer(id).unwrap();
        let reste: Option<u32> = b.moteur.valeur("SELECT COUNT(*) FROM versions", vec![]).unwrap();
        assert_eq!(reste, Some(0));
        assert!(matches!(b.restaurer(id, &versions[0]), Err(Erreur::PageIntrouvable)));
    }

    #[test]
    fn restaurer_sans_prendre_le_titre_ni_le_jour_d_une_autre_page() {
        let mut b = base();
        let du = |titre: &str, contenu: &str, date: &str| Saisie {
            jour: Some(jour(date)),
            ..saisie(titre, contenu, "", &[])
        };
        let id = b.enregistrer(None, &du("Été", "avant", "2026-12-27")).unwrap();
        b.enregistrer(Some(id), &du("Hiver", "après", "2026-12-28")).unwrap();
        b.enregistrer(None, &du("ete", "", "2026-12-27")).unwrap();
        let version = b.versions(id).unwrap().remove(0);
        b.restaurer(id, &version).unwrap();
        assert_eq!(b.lire(id).unwrap().saisie(), du("Hiver", "avant", "2026-12-28"));
    }

    #[test]
    fn liens_entre_pages() {
        let mut b = base();
        let ete = b.enregistrer(None, &saisie("Été", "[[Été]] [[Absente]]", "", &[])).unwrap();
        b.enregistrer(None, &saisie("Zoo", "voir [[ete]]", "", &[])).unwrap();
        let avril = b.enregistrer(None, &saisie("Avril", "[[ÉTÉ|la suite]]", "", &[])).unwrap();
        b.enregistrer(None, &saisie("Sans lien", "Été `[[Été]]` [[Hiver]]", "", &[])).unwrap();
        for (titre, date) in [("Ancienne", "2026-12-01"), ("Récente", "2026-12-28")] {
            let note = Saisie { jour: Some(jour(date)), ..saisie(titre, "[[Été]]", "", &[]) };
            b.enregistrer(None, &note).unwrap();
        }
        let renvois = |b: &Base| -> Vec<String> {
            let page = b.lire(ete).unwrap();
            b.renvois(&page).unwrap().into_iter().map(|(_, titre)| titre).collect()
        };
        assert_eq!(renvois(&b), ["Avril", "Zoo", "Récente", "Ancienne"]);
        b.enregistrer(Some(avril), &saisie("Avril", "", "", &[])).unwrap();
        assert_eq!(renvois(&b), ["Zoo", "Récente", "Ancienne"]);

        assert_eq!(b.page_titree(" ETE ").unwrap(), Some(ete));
        assert_eq!(b.page_titree("Absente").unwrap(), None);
        assert_eq!(b.cles().unwrap().len(), 6);
        assert!(b.cles().unwrap().contains("ete"));
    }

    #[test]
    fn les_liens_suivent_une_page_renommee() {
        let mut b = base();
        let ete = b.enregistrer(None, &saisie("Été", "", "", &[])).unwrap();
        let source = saisie("Source", "[[ete]] [[Été|la suite]] [[Autre]]", "Cat", &["t"]);
        let source = b.enregistrer(None, &source).unwrap();
        let autre = b.enregistrer(None, &saisie("Autre", "Été, [[Source]]", "", &[])).unwrap();
        b.moteur.executer("UPDATE pages SET modifie_le = 1000", vec![]).unwrap();
        let avant = b.lire(source).unwrap();

        // Ni la casse ni les accents ne comptent dans un lien.
        b.enregistrer(Some(ete), &saisie("ETE", "", "", &[])).unwrap();
        assert!(b.versions(source).unwrap().is_empty());
        // Un titre refusé ne change rien.
        assert!(b.enregistrer(Some(ete), &saisie("Autre", "", "", &[])).is_err());
        assert_eq!(b.lire(source).unwrap().contenu, avant.contenu);

        b.enregistrer(Some(ete), &saisie("Hiver", "[[Été]] [[Source]]", "", &[])).unwrap();
        let apres = b.lire(source).unwrap();
        assert_eq!(apres.contenu, "[[Hiver]] [[Hiver|la suite]] [[Autre]]");
        assert_eq!(apres.modifie_le, avant.modifie_le);
        assert_eq!((apres.categorie, apres.tags), (avant.categorie.clone(), avant.tags.clone()));
        assert!(chercher(&b, "hiver").contains(&"Source".to_owned()));
        let hiver = b.lire(ete).unwrap();
        assert_eq!(hiver.contenu, "[[Hiver]] [[Source]]");
        assert_eq!(b.renvois(&hiver).unwrap(), [(source, "Source".into())]);
        let versions = b.versions(source).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].saisie, avant.saisie());
        assert!(b.versions(autre).unwrap().is_empty());

        // Restaurer l'ancien titre ramène aussi les liens.
        let version = b.versions(ete).unwrap().remove(0);
        b.restaurer(ete, &version).unwrap();
        assert_eq!(b.lire(source).unwrap().contenu, "[[ETE]] [[ETE|la suite]] [[Autre]]");
    }

    #[test]
    fn une_ancienne_base_est_mise_a_jour() {
        let dossier = tempfile::tempdir().unwrap();
        let chemin = dossier.path().join("wiki.db");
        creer_version_1(&chemin);
        // La seconde ouverture ne refait pas la mise à jour.
        for _ in 0..2 {
            let mut b = Base::ouvrir(&chemin).unwrap();
            let page = b.lire(1).unwrap();
            assert_eq!((page.titre.as_str(), page.contenu.as_str()), ("Été", "texte"));
            assert_eq!((page.categorie.unwrap().nom.as_str(), page.jour), ("Cat", None));
            assert_eq!(chercher(&b, "ete"), ["Été"]);
            let saisie = Saisie { jour: Some(jour("2026-12-28")), ..Default::default() };
            let essai = Saisie { titre: "Essai".into(), ..saisie };
            let id = b.enregistrer(None, &essai).unwrap();
            assert_eq!(b.page_du_jour(jour("2026-12-28")).unwrap(), Some(id));
            b.supprimer(id).unwrap();
        }
    }

    #[test]
    fn les_donnees_survivent_a_la_reouverture() {
        let dossier = tempfile::tempdir().unwrap();
        let chemin = dossier.path().join("wiki.db");
        let id = {
            let mut b = Base::ouvrir(&chemin).unwrap();
            b.enregistrer(None, &saisie("A", "texte", "", &[])).unwrap()
        };
        assert_eq!(Base::ouvrir(&chemin).unwrap().lire(id).unwrap().contenu, "texte");

        Connection::open(&chemin).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(Base::ouvrir(&chemin), Err(Erreur::VersionTropRecente)));
    }
}
