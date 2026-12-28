//! Stockage des pages dans un fichier SQLite.
//!
//! Le schéma se limite à des types et contraintes qui existent aussi dans
//! MySQL, pour permettre un export ultérieur. Les colonnes `cle` contiennent le
//! nom sans casse ni accents : leur unicité évite les doublons que MySQL
//! refuserait, ses comparaisons ignorant par défaut la casse et les accents.
//! `contenu_cle` ne sert qu'à la recherche locale et n'a pas à être exportée.

pub mod echange;

use std::{
    collections::{BTreeSet, HashSet},
    fmt, io,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};

use crate::{
    markdown,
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

pub const LONGUEUR_MAX_NOM: usize = 200;
pub const LIMITE_RESULTATS: usize = 200;
const LONGUEUR_EXTRAIT: usize = 180;

#[derive(Debug)]
pub enum Erreur {
    TitreVide,
    TitreDejaPris(String),
    NomTropLong(String),
    PageIntrouvable,
    VersionTropRecente,
    /// Le fichier à importer n'est pas une base du wiki, ou il est abîmé.
    FichierInvalide,
    /// L'export écraserait la base en cours d'utilisation.
    FichierDuWiki,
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
            Self::VersionTropRecente => {
                write!(f, "Cette base a été créée par une version plus récente de l'application.")
            }
            Self::FichierInvalide => {
                write!(f, "Ce fichier n'est pas une base du wiki, ou il est abîmé.")
            }
            Self::FichierDuWiki => {
                write!(
                    f,
                    "Ce fichier est la base que l'application utilise. Choisissez-en un autre."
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
        }
    }
}

impl std::error::Error for Erreur {}

impl From<rusqlite::Error> for Erreur {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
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
    fn saisie(&self) -> Saisie {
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
    connexion: Connection,
}

impl Base {
    pub fn ouvrir(chemin: &Path) -> Resultat<Self> {
        Self::initialiser(Connection::open(chemin)?)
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
        Ok(Self { connexion })
    }

    /// Crée la page si `id` vaut `None`, la modifie sinon. Renvoie son id.
    /// L'ancien état d'une page modifiée rejoint son historique.
    pub fn enregistrer(&mut self, id: Option<i64>, saisie: &Saisie) -> Resultat<i64> {
        let (titre, cle) = titre_et_cle(&saisie.titre)?;
        let tx = self.connexion.transaction()?;
        let homonyme: Option<String> = tx
            .query_row(
                "SELECT titre FROM pages WHERE cle = ?1 AND id IS NOT ?2",
                params![cle, id],
                |l| l.get(0),
            )
            .optional()?;
        if let Some(homonyme) = homonyme {
            return Err(Erreur::TitreDejaPris(homonyme));
        }

        let maintenant = Utc::now().timestamp();
        let contenu_cle = plier(&saisie.contenu);
        let ancienne = id.map(|id| lire_page(&tx, id)).transpose()?;
        let id = match id {
            None => {
                tx.execute(
                    "INSERT INTO pages
                         (titre, cle, contenu, contenu_cle, jour, cree_le, modifie_le)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![titre, cle, saisie.contenu, contenu_cle, saisie.jour, maintenant],
                )?;
                tx.last_insert_rowid()
            }
            Some(id) => {
                tx.execute(
                    "UPDATE pages SET titre = ?1, cle = ?2, contenu = ?3, contenu_cle = ?4,
                                      categorie_id = NULL, jour = ?5, modifie_le = ?6
                     WHERE id = ?7",
                    params![titre, cle, saisie.contenu, contenu_cle, saisie.jour, maintenant, id],
                )?;
                tx.execute("DELETE FROM page_tags WHERE page_id = ?1", [id])?;
                // Avant de rattacher les étiquettes : la seule page d'une
                // catégorie peut ainsi en corriger la casse ou les accents.
                supprimer_etiquettes_inutilisees(&tx)?;
                id
            }
        };

        rattacher(&tx, id, &saisie.categorie, saisie.tags.iter().map(String::as_str))?;
        if let Some(ancienne) = ancienne {
            let saisie = ancienne.saisie();
            // Enregistrer sans rien changer n'encombre pas l'historique, et la
            // page garde sa date.
            if saisie == lire_page(&tx, id)?.saisie() {
                tx.rollback()?;
                return Ok(id);
            }
            ajouter_version(&tx, id, &saisie, ancienne.modifie_le)?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Anciennes versions d'une page, de la plus récente à la plus ancienne.
    pub fn versions(&self, page: i64) -> Resultat<Vec<Version>> {
        let mut versions = lire_versions(&self.connexion, page)?;
        versions.reverse();
        Ok(versions)
    }

    /// Remet une page dans l'état d'une ancienne version. Son état actuel
    /// rejoint l'historique. Elle garde son titre ou son jour actuel si, depuis,
    /// une autre page a pris l'ancien.
    pub fn restaurer(&mut self, page: i64, version: &Version) -> Resultat<()> {
        let actuelle = self.lire(page)?;
        let mut saisie = version.saisie.clone();
        let titre_pris: bool = self.connexion.query_row(
            "SELECT EXISTS (SELECT 1 FROM pages WHERE cle = ?1 AND id <> ?2)",
            params![plier(&saisie.titre), page],
            |l| l.get(0),
        )?;
        if titre_pris {
            saisie.titre = actuelle.titre;
        }
        let jour_pris: bool = self.connexion.query_row(
            "SELECT EXISTS (SELECT 1 FROM pages WHERE jour = ?1 AND id <> ?2)",
            params![saisie.jour, page],
            |l| l.get(0),
        )?;
        if jour_pris {
            saisie.jour = actuelle.jour;
        }
        self.enregistrer(Some(page), &saisie)?;
        Ok(())
    }

    pub fn supprimer(&mut self, id: i64) -> Resultat<()> {
        let tx = self.connexion.transaction()?;
        tx.execute("DELETE FROM pages WHERE id = ?1", [id])?;
        supprimer_etiquettes_inutilisees(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn lire(&self, id: i64) -> Resultat<Page> {
        lire_page(&self.connexion, id)
    }

    /// Page journalière de ce jour. S'il y en a plusieurs, la première ajoutée.
    pub fn page_du_jour(&self, jour: NaiveDate) -> Resultat<Option<i64>> {
        Ok(self
            .connexion
            .query_row("SELECT id FROM pages WHERE jour = ?1 ORDER BY id LIMIT 1", [jour], |l| {
                l.get(0)
            })
            .optional()?)
    }

    /// Page portant ce titre, sans tenir compte de la casse ni des accents.
    pub fn page_titree(&self, titre: &str) -> Resultat<Option<i64>> {
        Ok(self
            .connexion
            .query_row("SELECT id FROM pages WHERE cle = ?1", [texte::cle(titre)], |l| l.get(0))
            .optional()?)
    }

    /// Clés des titres de toutes les pages.
    pub fn cles(&self) -> Resultat<HashSet<String>> {
        let mut requete = self.connexion.prepare_cached("SELECT cle FROM pages")?;
        let cles = requete.query_map([], |l| l.get(0))?;
        Ok(cles.collect::<Result<_, _>>()?)
    }

    /// Id et titre des autres pages qui contiennent un lien vers celle-ci : par
    /// ordre alphabétique, puis les pages journalières, des plus récentes aux
    /// plus anciennes.
    pub fn renvois(&self, page: &Page) -> Resultat<Vec<(i64, String)>> {
        let cle = texte::cle(&page.titre);
        let mut requete = self.connexion.prepare_cached(
            "SELECT id, titre, contenu FROM pages WHERE id <> ?1 AND instr(contenu, '[[')
             ORDER BY jour IS NOT NULL, jour DESC, cle",
        )?;
        let mut lignes = requete.query([page.id])?;
        let mut renvois = Vec::new();
        while let Some(ligne) = lignes.next()? {
            let contenu: String = ligne.get(2)?;
            if markdown::pages_liees(&contenu).contains(&cle) {
                renvois.push((ligne.get(0)?, ligne.get(1)?));
            }
        }
        Ok(renvois)
    }

    /// Jours qui ont une page journalière.
    pub fn jours(&self) -> Resultat<BTreeSet<NaiveDate>> {
        let mut requete =
            self.connexion.prepare_cached("SELECT jour FROM pages WHERE jour IS NOT NULL")?;
        let jours = requete.query_map([], |l| l.get(0))?;
        Ok(jours.collect::<Result<_, _>>()?)
    }

    /// Pages correspondant au filtre. Chaque mot cherché doit figurer dans le
    /// titre, le contenu, la catégorie ou un tag. Les pages dont le titre
    /// contient le plus de mots viennent d'abord, puis les plus récentes. Les
    /// pages journalières, elles, suivent toujours l'ordre de leurs dates.
    pub fn rechercher(&self, filtre: &Filtre) -> Resultat<Vec<Apercu>> {
        let mots: Vec<String> =
            plier(&filtre.texte).split_whitespace().take(16).map(str::to_owned).collect();

        let mut conditions = vec!["1".to_owned()];
        let mut score = Vec::new();
        for n in 1..=mots.len() {
            conditions.push(format!(
                "(instr(p.cle, ?{n}) OR instr(p.contenu_cle, ?{n}) OR instr(c.cle, ?{n})
                  OR EXISTS (SELECT 1 FROM page_tags pt JOIN tags t ON t.id = pt.tag_id
                             WHERE pt.page_id = p.id AND instr(t.cle, ?{n})))"
            ));
            score.push(format!("(instr(p.cle, ?{n}) > 0)"));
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
            None if score.is_empty() => "p.modifie_le DESC, p.id DESC".to_owned(),
            None => format!("{} DESC, p.modifie_le DESC, p.id DESC", score.join(" + ")),
        };
        let sql = format!(
            "SELECT p.id, p.titre, p.contenu, c.id, c.nom, p.modifie_le, p.jour
             FROM pages p LEFT JOIN categories c ON c.id = p.categorie_id
             WHERE {} ORDER BY {tri} LIMIT {LIMITE_RESULTATS}",
            conditions.join(" AND "),
        );

        let mut requete = self.connexion.prepare(&sql)?;
        let mut apercus = requete
            .query_map(params_from_iter(&mots), |l| {
                let contenu: String = l.get(2)?;
                Ok(Apercu {
                    id: l.get(0)?,
                    titre: l.get(1)?,
                    categorie: categorie(l, 3)?,
                    tags: Vec::new(),
                    jour: l.get(6)?,
                    modifie_le: date(l.get(5)?),
                    extrait: extrait(&markdown::texte_brut(&contenu), &mots, LONGUEUR_EXTRAIT),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for apercu in &mut apercus {
            apercu.tags = tags_de(&self.connexion, apercu.id)?;
        }
        Ok(apercus)
    }

    /// Catégories existantes, avec leur nombre de pages.
    pub fn categories(&self) -> Resultat<Vec<(Etiquette, u32)>> {
        self.etiquettes(
            "SELECT c.id, c.nom, COUNT(*) FROM categories c JOIN pages p ON p.categorie_id = c.id
             GROUP BY c.id ORDER BY c.cle",
        )
    }

    /// Tags existants, avec leur nombre de pages.
    pub fn tags(&self) -> Resultat<Vec<(Etiquette, u32)>> {
        self.etiquettes(
            "SELECT t.id, t.nom, COUNT(*) FROM tags t JOIN page_tags pt ON pt.tag_id = t.id
             GROUP BY t.id ORDER BY t.cle",
        )
    }

    pub fn compter(&self) -> Resultat<Nombres> {
        Ok(self.connexion.query_row(
            "SELECT COUNT(*), COUNT(*) - COUNT(categorie_id), COUNT(jour) FROM pages",
            [],
            |l| {
                Ok(Nombres { total: l.get(0)?, sans_categorie: l.get(1)?, journalieres: l.get(2)? })
            },
        )?)
    }

    fn etiquettes(&self, sql: &str) -> Resultat<Vec<(Etiquette, u32)>> {
        let mut requete = self.connexion.prepare_cached(sql)?;
        let lignes = requete
            .query_map([], |l| Ok((Etiquette { id: l.get(0)?, nom: l.get(1)? }, l.get(2)?)))?;
        Ok(lignes.collect::<Result<_, _>>()?)
    }
}

fn lire_page(connexion: &Connection, id: i64) -> Resultat<Page> {
    let page = connexion
        .query_row(
            "SELECT p.titre, p.contenu, c.id, c.nom, p.cree_le, p.modifie_le, p.jour
             FROM pages p LEFT JOIN categories c ON c.id = p.categorie_id
             WHERE p.id = ?1",
            [id],
            |l| {
                Ok(Page {
                    id,
                    titre: l.get(0)?,
                    contenu: l.get(1)?,
                    categorie: categorie(l, 2)?,
                    tags: Vec::new(),
                    jour: l.get(6)?,
                    cree_le: date(l.get(4)?),
                    modifie_le: date(l.get(5)?),
                })
            },
        )
        .optional()?
        .ok_or(Erreur::PageIntrouvable)?;
    Ok(Page { tags: tags_de(connexion, id)?, ..page })
}

fn tags_de(connexion: &Connection, page: i64) -> Resultat<Vec<Etiquette>> {
    let mut requete = connexion.prepare_cached(
        "SELECT t.id, t.nom FROM tags t JOIN page_tags pt ON pt.tag_id = t.id
         WHERE pt.page_id = ?1 ORDER BY t.cle",
    )?;
    let lignes = requete.query_map([page], |l| Ok(Etiquette { id: l.get(0)?, nom: l.get(1)? }))?;
    Ok(lignes.collect::<Result<_, _>>()?)
}

/// Anciennes versions d'une page, dans l'ordre où elles ont été remplacées.
fn lire_versions(connexion: &Connection, page: i64) -> Resultat<Vec<Version>> {
    let mut requete = connexion.prepare_cached(
        "SELECT id, titre, contenu, categorie, tags, jour, modifie_le
         FROM versions WHERE page_id = ?1 ORDER BY id",
    )?;
    let lignes = requete.query_map([page], |l| {
        let tags: String = l.get(4)?;
        Ok(Version {
            id: l.get(0)?,
            saisie: Saisie {
                titre: l.get(1)?,
                contenu: l.get(2)?,
                categorie: l.get(3)?,
                tags: separer_tags(&tags),
                jour: l.get(5)?,
            },
            modifie_le: date(l.get(6)?),
        })
    })?;
    Ok(lignes.collect::<Result<_, _>>()?)
}

fn ajouter_version(
    tx: &Transaction,
    page: i64,
    saisie: &Saisie,
    modifie_le: DateTime<Utc>,
) -> Resultat<()> {
    tx.execute(
        "INSERT INTO versions (page_id, titre, contenu, categorie, tags, jour, modifie_le)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            page,
            saisie.titre,
            saisie.contenu,
            saisie.categorie,
            saisie.tags.join(", "),
            saisie.jour,
            modifie_le.timestamp()
        ],
    )?;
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

/// Id de la catégorie ou du tag portant ce nom, créé au besoin. `None` si le
/// nom est vide.
fn etiquette(tx: &Transaction, table: &str, nom: &str) -> Resultat<Option<i64>> {
    let nom = nettoyer(nom);
    let cle = plier(&nom);
    if cle.is_empty() {
        return Ok(None);
    }
    verifier_longueur(&nom)?;
    let existant = tx
        .query_row(&format!("SELECT id FROM {table} WHERE cle = ?1"), [&cle], |l| l.get(0))
        .optional()?;
    if existant.is_some() {
        return Ok(existant);
    }
    tx.execute(&format!("INSERT INTO {table} (nom, cle) VALUES (?1, ?2)"), [&nom, &cle])?;
    Ok(Some(tx.last_insert_rowid()))
}

/// Donne sa catégorie et ses tags à une page qui n'en a pas encore.
fn rattacher<'a>(
    tx: &Transaction,
    page: i64,
    categorie: &str,
    tags: impl IntoIterator<Item = &'a str>,
) -> Resultat<()> {
    if let Some(categorie) = etiquette(tx, "categories", categorie)? {
        tx.execute("UPDATE pages SET categorie_id = ?1 WHERE id = ?2", [categorie, page])?;
    }
    for tag in tags {
        if let Some(tag) = etiquette(tx, "tags", tag)? {
            tx.execute(
                "INSERT OR IGNORE INTO page_tags (page_id, tag_id) VALUES (?1, ?2)",
                [page, tag],
            )?;
        }
    }
    Ok(())
}

fn supprimer_etiquettes_inutilisees(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "DELETE FROM categories WHERE NOT EXISTS
             (SELECT 1 FROM pages WHERE categorie_id = categories.id);
         DELETE FROM tags WHERE NOT EXISTS
             (SELECT 1 FROM page_tags WHERE tag_id = tags.id);",
    )
}

fn categorie(ligne: &rusqlite::Row, colonne: usize) -> rusqlite::Result<Option<Etiquette>> {
    Ok(match ligne.get(colonne)? {
        Some(id) => Some(Etiquette { id, nom: ligne.get(colonne + 1)? }),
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

    fn base() -> Base {
        Base::initialiser(Connection::open_in_memory().unwrap()).unwrap()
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
        b.connexion.execute("UPDATE pages SET modifie_le = 1000", []).unwrap();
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
        let reste: u32 =
            b.connexion.query_row("SELECT COUNT(*) FROM versions", [], |l| l.get(0)).unwrap();
        assert_eq!(reste, 0);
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
