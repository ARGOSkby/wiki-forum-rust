//! Export et import de tout le wiki dans un seul fichier.
//!
//! Le fichier exporté est une base du wiki à laquelle s'ajoute une table
//! `images`. Un `wiki.db` copié à la main s'importe donc aussi, sans images.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

use chrono::Local;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};
use tempfile::NamedTempFile;

use super::*;

const TABLE_IMAGES: &str = "
DROP TABLE IF EXISTS images;
CREATE TABLE images (
    nom     VARCHAR(255) PRIMARY KEY, -- chemin relatif, séparé par des « / »
    contenu LONGBLOB NOT NULL
);
";

/// Seules les images que les pages savent afficher sont échangées : un fichier
/// importé ne peut pas déposer autre chose, comme un programme.
const FORMATS: [&str; 5] = ["gif", "jpeg", "jpg", "png", "webp"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Garde les pages actuelles et ajoute celles du fichier.
    Ajouter,
    /// Ne garde que les pages du fichier.
    Remplacer,
}

/// Ce qu'un import a changé, ou changerait.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bilan {
    /// Pages ajoutées sous leur propre titre.
    pub nouvelles: usize,
    /// Pages déjà présentes avec le même contenu, laissées telles quelles.
    pub identiques: usize,
    /// Titres donnés aux pages dont le titre était déjà pris par une autre.
    pub renommees: Vec<String>,
    /// Noms donnés aux images dont le nom était déjà pris par une autre.
    pub images_renommees: Vec<String>,
    /// Images dont le nom ou le format n'est pas accepté.
    pub images_ignorees: usize,
}

/// Enregistre toutes les pages et les images dans `destination`, en remplaçant
/// ce fichier s'il existe. Renvoie le nombre de pages et d'images.
pub fn exporter(base: &Base, images: &Path, destination: &Path) -> Resultat<(u32, u32)> {
    if est_la_base(base, destination) {
        return Err(Erreur::FichierDuWiki);
    }
    // Un export interrompu ne doit pas abîmer un fichier existant : tout est
    // écrit à part, puis mis en place d'un coup.
    let dossier = destination.parent().unwrap_or(Path::new(""));
    let provisoire = NamedTempFile::new_in(dossier).map_err(sur(dossier))?.into_temp_path();
    let chemin = provisoire.to_str().ok_or_else(|| {
        Erreur::Fichier(destination.into(), io::Error::from(io::ErrorKind::InvalidFilename))
    })?;
    base.connexion.execute("VACUUM INTO ?1", [chemin])?;

    let mut copie = Connection::open(&provisoire)?;
    let tx = copie.transaction()?;
    tx.execute_batch(TABLE_IMAGES)?;
    let noms = lister_images(images)?;
    for nom in &noms {
        let chemin = images.join(nom);
        let contenu = fs::read(&chemin).map_err(sur(&chemin))?;
        tx.execute("INSERT INTO images (nom, contenu) VALUES (?1, ?2)", params![nom, contenu])?;
    }
    let pages = tx.query_row("SELECT COUNT(*) FROM pages", [], |l| l.get(0))?;
    tx.commit()?;
    copie.close().map_err(|(_, e)| e)?;

    provisoire.persist(destination).map_err(|e| Erreur::Fichier(destination.into(), e.error))?;
    Ok((pages, noms.len() as u32))
}

/// Une page du fichier et ses anciennes versions, dans l'ordre.
type PageEtVersions = (Page, Vec<Version>);

/// Un fichier prêt à être importé, déjà vérifié.
pub struct Import {
    source: Base,
    pages: Vec<PageEtVersions>,
    /// Nom du fichier, pour l'affichage.
    pub nom: String,
    pub images: u32,
    /// Ce que ferait [`Mode::Ajouter`].
    pub ajout: Bilan,
}

impl Import {
    /// Lit et vérifie le fichier, sans rien changer au wiki.
    pub fn preparer(base: &mut Base, fichier: &Path) -> Resultat<Self> {
        // SQLite n'expliquerait pas pourquoi le fichier ne s'ouvre pas.
        File::open(fichier).map_err(sur(fichier))?;
        let source = Connection::open_with_flags(
            fichier,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let (pages, images) = lire_source(&source).map_err(|erreur| match erreur {
            Erreur::Sqlite(e) if est_un_defaut_du_fichier(&e) => Erreur::FichierInvalide,
            Erreur::TitreVide | Erreur::NomTropLong(_) => Erreur::FichierInvalide,
            erreur => erreur,
        })?;

        // Un essai aussitôt annulé donne le résultat exact.
        let tx = base.connexion.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ajout = ajouter_pages(&tx, &pages)?;
        tx.rollback()?;

        let nom = fichier.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Self { source: Base { connexion: source }, pages, nom, images, ajout })
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    /// Importe le fichier après avoir exporté le wiki actuel dans
    /// `sauvegardes`. Renvoie le bilan et le chemin de cette sauvegarde.
    pub fn appliquer(
        &self,
        base: &mut Base,
        images: &Path,
        sauvegardes: &Path,
        mode: Mode,
    ) -> Resultat<(Bilan, PathBuf)> {
        fs::create_dir_all(sauvegardes).map_err(sur(sauvegardes))?;
        let nom = Local::now().format("avant-import %Y-%m-%d %Hh%Mm%S.db").to_string();
        let sauvegarde = sauvegardes.join(nom);
        exporter(base, images, &sauvegarde)?;

        // Les pages ne sont validées qu'une fois les images en place : en cas
        // d'erreur, elles restent toutes comme avant.
        let tx = base.connexion.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if mode == Mode::Remplacer {
            tx.execute_batch(
                "DELETE FROM page_tags; DELETE FROM pages;
                 DELETE FROM categories; DELETE FROM tags;",
            )?;
        }
        let mut bilan = ajouter_pages(&tx, &self.pages)?;
        self.copier_images(images, mode, &mut bilan)?;
        tx.commit()?;
        Ok((bilan, sauvegarde))
    }

    /// Les images du wiki absentes du fichier sont gardées dans tous les cas.
    fn copier_images(&self, images: &Path, mode: Mode, bilan: &mut Bilan) -> Resultat<()> {
        if self.images == 0 {
            return Ok(());
        }
        let mut requete =
            self.source.connexion.prepare("SELECT nom, contenu FROM images ORDER BY nom")?;
        let mut lignes = requete.query([])?;
        while let Some(ligne) = lignes.next()? {
            let nom: String = ligne.get(0)?;
            let contenu: Vec<u8> = ligne.get(1)?;
            if !nom_accepte(&nom) {
                bilan.images_ignorees += 1;
                continue;
            }
            for essai in 0.. {
                let candidat = nom_de_copie(&nom, essai);
                let chemin = images.join(&candidat);
                let libre = !chemin.exists();
                if !libre && fs::read(&chemin).map_err(sur(&chemin))? == contenu {
                    break;
                }
                if libre || mode == Mode::Remplacer {
                    ecrire(&chemin, &contenu)?;
                    if essai > 0 {
                        bilan.images_renommees.push(candidat);
                    }
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Pages du fichier et nombre d'images, après contrôle de son contenu.
fn lire_source(source: &Connection) -> Resultat<(Vec<PageEtVersions>, u32)> {
    source.busy_timeout(Duration::from_secs(5))?;
    let tables: HashSet<String> = source
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")?
        .query_map([], |l| l.get(0))?
        .collect::<Result<_, _>>()?;
    if !["pages", "categories", "tags", "page_tags"].iter().all(|t| tables.contains(*t)) {
        return Err(Erreur::FichierInvalide);
    }
    match source.pragma_query_value(None, "user_version", |l| l.get(0))? {
        VERSION_SCHEMA if tables.contains("versions") => {}
        // Avant l'historique des pages.
        2 => {}
        // Avant les pages journalières. Le fichier est en lecture seule : cette
        // vue, qui passe avant la table, lui ajoute la colonne manquante.
        1 => source
            .execute_batch("CREATE TEMP VIEW pages AS SELECT *, NULL AS jour FROM main.pages")?,
        version if version > VERSION_SCHEMA => return Err(Erreur::VersionTropRecente),
        _ => return Err(Erreur::FichierInvalide),
    }
    let etat: String = source.query_row("PRAGMA quick_check(1)", [], |l| l.get(0))?;
    if etat != "ok" {
        return Err(Erreur::FichierInvalide);
    }

    let ids: Vec<i64> = source
        .prepare("SELECT id FROM pages ORDER BY id")?
        .query_map([], |l| l.get(0))?
        .collect::<Result<_, _>>()?;
    let mut pages = Vec::with_capacity(ids.len());
    for id in ids {
        let page = lire_page(source, id)?;
        titre_et_cle(&page.titre)?;
        for etiquette in page.categorie.iter().chain(&page.tags) {
            verifier_longueur(&etiquette.nom)?;
        }
        let versions =
            if tables.contains("versions") { lire_versions(source, id)? } else { Vec::new() };
        for Version { saisie, .. } in &versions {
            titre_et_cle(&saisie.titre)?;
            for nom in std::iter::once(&saisie.categorie).chain(&saisie.tags) {
                verifier_longueur(nom)?;
            }
        }
        pages.push((page, versions));
    }
    let images = if tables.contains("images") {
        // Échoue si ce n'est pas la table attendue.
        source.query_row("SELECT COUNT(nom) FROM images WHERE contenu NOTNULL", [], |l| l.get(0))?
    } else {
        0
    };
    Ok((pages, images))
}

/// Vrai si l'erreur vient du contenu du fichier, et non d'un accès refusé, d'un
/// disque débranché…
fn est_un_defaut_du_fichier(erreur: &rusqlite::Error) -> bool {
    match erreur {
        rusqlite::Error::SqliteFailure(e, _) => matches!(
            e.code,
            // `Unknown` couvre une table qui n'a pas les colonnes attendues.
            ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt | ErrorCode::Unknown
        ),
        rusqlite::Error::SqlInputError { .. }
        | rusqlite::Error::InvalidColumnType(..)
        | rusqlite::Error::FromSqlConversionFailure(..)
        | rusqlite::Error::Utf8Error(..) => true,
        _ => false,
    }
}

/// Ajoute les pages, avec leur historique, sans jamais toucher à celles qui
/// existent.
fn ajouter_pages(tx: &Transaction, pages: &[PageEtVersions]) -> Resultat<Bilan> {
    let mut bilan = Bilan::default();
    'pages: for (page, versions) in pages {
        for essai in 0.. {
            let (titre, cle) = titre_et_cle(&titre_de_copie(&page.titre, essai))?;
            let homonyme = tx
                .query_row("SELECT id FROM pages WHERE cle = ?1", [&cle], |l| l.get(0))
                .optional()?;
            if let Some(homonyme) = homonyme {
                if meme_contenu(&lire_page(tx, homonyme)?, page) {
                    bilan.identiques += 1;
                    continue 'pages;
                }
                continue;
            }
            tx.execute(
                "INSERT INTO pages (titre, cle, contenu, contenu_cle, jour, cree_le, modifie_le)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    titre,
                    cle,
                    page.contenu,
                    plier(&page.contenu),
                    page.jour,
                    page.cree_le.timestamp(),
                    page.modifie_le.timestamp()
                ],
            )?;
            let id = tx.last_insert_rowid();
            let categorie = page.categorie.as_ref().map_or("", |c| &c.nom);
            let tags = page.tags.iter().map(|t| t.nom.as_str());
            rattacher(tx, id, categorie, tags)?;
            for version in versions {
                ajouter_version(tx, id, &version.saisie, version.modifie_le)?;
            }
            if essai == 0 {
                bilan.nouvelles += 1;
            } else {
                bilan.renommees.push(titre);
            }
            continue 'pages;
        }
    }
    Ok(bilan)
}

fn meme_contenu(a: &Page, b: &Page) -> bool {
    let categorie = |page: &Page| page.categorie.as_ref().map(|c| plier(&c.nom));
    let tags = |page: &Page| page.tags.iter().map(|t| plier(&t.nom)).collect::<HashSet<_>>();
    a.contenu == b.contenu && a.jour == b.jour && categorie(a) == categorie(b) && tags(a) == tags(b)
}

fn suffixe_de_copie(essai: usize) -> String {
    match essai {
        0 => String::new(),
        1 => " (importée)".into(),
        n => format!(" (importée {n})"),
    }
}

fn titre_de_copie(titre: &str, essai: usize) -> String {
    let suffixe = suffixe_de_copie(essai);
    let place = LONGUEUR_MAX_NOM - suffixe.chars().count();
    if titre.chars().count() <= place {
        return format!("{titre}{suffixe}");
    }
    let debut: String = titre.chars().take(place).collect();
    format!("{}{suffixe}", debut.trim_end())
}

fn nom_de_copie(nom: &str, essai: usize) -> String {
    let (base, extension) = nom.rsplit_once('.').unwrap_or((nom, ""));
    format!("{base}{}.{extension}", suffixe_de_copie(essai))
}

/// Vrai si `nom` désigne une image rangée dans le dossier des images, avec un
/// nom que Windows accepte.
fn nom_accepte(nom: &str) -> bool {
    let partie_acceptee = |partie: &str| {
        !partie.is_empty()
            && !partie.ends_with(['.', ' '])
            && !partie.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !partie.contains(char::is_control)
    };
    nom.split('/').all(partie_acceptee)
        && nom
            .rsplit_once('.')
            .is_some_and(|(_, extension)| FORMATS.contains(&&*extension.to_ascii_lowercase()))
}

/// Chemins des images, relatifs au dossier et séparés par des « / ».
fn lister_images(dossier: &Path) -> Resultat<Vec<String>> {
    fn parcourir(dossier: &Path, prefixe: &str, noms: &mut Vec<String>) -> Resultat<()> {
        for entree in fs::read_dir(dossier).map_err(sur(dossier))? {
            let entree = entree.map_err(sur(dossier))?;
            let chemin = entree.path();
            let genre = entree.file_type().map_err(sur(&chemin))?;
            let Ok(nom) = entree.file_name().into_string() else { continue };
            let nom = format!("{prefixe}{nom}");
            if genre.is_dir() {
                parcourir(&chemin, &format!("{nom}/"), noms)?;
            } else if genre.is_file() && nom_accepte(&nom) {
                noms.push(nom);
            }
        }
        Ok(())
    }

    let mut noms = Vec::new();
    if dossier.exists() {
        parcourir(dossier, "", &mut noms)?;
    }
    noms.sort();
    Ok(noms)
}

fn ecrire(chemin: &Path, contenu: &[u8]) -> Resultat<()> {
    let dossier = chemin.parent().unwrap_or(Path::new(""));
    fs::create_dir_all(dossier).map_err(sur(dossier))?;
    let mut provisoire = NamedTempFile::new_in(dossier).map_err(sur(dossier))?;
    provisoire.write_all(contenu).map_err(sur(chemin))?;
    provisoire.persist(chemin).map_err(|e| Erreur::Fichier(chemin.into(), e.error))?;
    Ok(())
}

fn est_la_base(base: &Base, chemin: &Path) -> bool {
    let reel = |chemin: &Path| fs::canonicalize(chemin).ok();
    let actuelle = base.connexion.path().and_then(|p| reel(Path::new(p)));
    actuelle.is_some() && actuelle == reel(chemin)
}

fn sur(chemin: &Path) -> impl FnOnce(io::Error) -> Erreur {
    let chemin = chemin.to_owned();
    move |e| Erreur::Fichier(chemin, e)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// Un wiki complet dans son propre dossier.
    struct Wiki {
        dossier: TempDir,
        base: Base,
    }

    impl Wiki {
        fn nouveau() -> Self {
            let dossier = tempfile::tempdir().unwrap();
            fs::create_dir(dossier.path().join("images")).unwrap();
            let base = Base::ouvrir(&dossier.path().join("wiki.db")).unwrap();
            Self { dossier, base }
        }

        fn chemin(&self, nom: &str) -> PathBuf {
            self.dossier.path().join(nom)
        }

        fn page(&mut self, titre: &str, contenu: &str, categorie: &str, tags: &[&str]) -> i64 {
            let saisie = Saisie {
                titre: titre.into(),
                contenu: contenu.into(),
                categorie: categorie.into(),
                tags: tags.iter().map(|t| t.to_string()).collect(),
                jour: None,
            };
            self.base.enregistrer(None, &saisie).unwrap()
        }

        fn image(&self, nom: &str, contenu: &str) {
            let chemin = self.chemin("images").join(nom);
            fs::create_dir_all(chemin.parent().unwrap()).unwrap();
            fs::write(chemin, contenu).unwrap();
        }

        fn lire_image(&self, nom: &str) -> String {
            fs::read_to_string(self.chemin("images").join(nom)).unwrap()
        }

        fn exporter(&self) -> PathBuf {
            let fichier = self.chemin("export.db");
            exporter(&self.base, &self.chemin("images"), &fichier).unwrap();
            fichier
        }

        fn importer(&mut self, fichier: &Path, mode: Mode) -> (Bilan, PathBuf) {
            let import = Import::preparer(&mut self.base, fichier).unwrap();
            let (images, sauvegardes) = (self.chemin("images"), self.chemin("sauvegardes"));
            import.appliquer(&mut self.base, &images, &sauvegardes, mode).unwrap()
        }

        /// Titre, contenu, catégorie et tags de chaque page, par ordre de titre.
        fn pages(&self) -> Vec<String> {
            let mut pages: Vec<String> = self
                .base
                .rechercher(&Filtre::default())
                .unwrap()
                .iter()
                .map(|a| {
                    let p = self.base.lire(a.id).unwrap();
                    let categorie = p.categorie.map(|c| c.nom).unwrap_or_default();
                    let tags: Vec<_> = p.tags.into_iter().map(|t| t.nom).collect();
                    format!("{}|{}|{categorie}|{}", p.titre, p.contenu, tags.join(","))
                })
                .collect();
            pages.sort();
            pages
        }

        fn preparer(&mut self, fichier: &Path) -> Erreur {
            Import::preparer(&mut self.base, fichier).err().expect("le fichier devrait être refusé")
        }
    }

    #[test]
    fn aller_retour_complet() {
        let mut a = Wiki::nouveau();
        let id = a.page("Été", "![](chat.png)", "Voyages", &["mer", "Soleil"]);
        a.page("Vide", "", "", &[]);
        a.base
            .connexion
            .execute("UPDATE pages SET cree_le = 1000, modifie_le = 2000 WHERE id = ?1", [id])
            .unwrap();
        a.image("chat.png", "chat");
        a.image("sous dossier/É.JPG", "e");
        a.image("programme.exe", "non");
        let fichier = a.chemin("export.db");
        fs::write(&fichier, "ancien export").unwrap();
        assert_eq!(exporter(&a.base, &a.chemin("images"), &fichier).unwrap(), (2, 2));
        // Aucun fichier provisoire ne reste.
        assert_eq!(fs::read_dir(a.dossier.path()).unwrap().count(), 3);

        for mode in [Mode::Ajouter, Mode::Remplacer] {
            let mut b = Wiki::nouveau();
            let (bilan, _) = b.importer(&fichier, mode);
            assert_eq!(bilan, Bilan { nouvelles: 2, ..Default::default() });
            assert_eq!(b.pages(), a.pages());
            assert_eq!(b.lire_image("chat.png"), "chat");
            assert_eq!(b.lire_image("sous dossier/É.JPG"), "e");
            assert!(!b.chemin("images/programme.exe").exists());
            let trouvees =
                b.base.rechercher(&Filtre { texte: "ete".into(), ..Default::default() }).unwrap();
            let page = b.base.lire(trouvees[0].id).unwrap();
            assert_eq!((page.cree_le.timestamp(), page.modifie_le.timestamp()), (1000, 2000));
        }
    }

    #[test]
    fn ajouter_ne_perd_rien() {
        let mut a = Wiki::nouveau();
        a.page("Commune", "pareil", "Cat", &["x", "y"]);
        a.page("ete", "la leur", "cat", &[]);
        a.page("Nouvelle", "", "Autre", &[]);
        a.image("chat.png", "leur chat");
        a.image("chien.png", "chien");
        let fichier = a.exporter();

        let mut b = Wiki::nouveau();
        b.page("Commune", "pareil", "CAT", &["Y", "X"]);
        b.page("Été", "la mienne", "", &[]);
        b.image("chat.png", "mon chat");
        let attendu = Bilan {
            nouvelles: 1,
            identiques: 1,
            renommees: vec!["ete (importée)".into()],
            ..Default::default()
        };
        let import = Import::preparer(&mut b.base, &fichier).unwrap();
        assert_eq!((&import.ajout, import.pages(), import.images), (&attendu, 3, 2));
        // Préparer n'a rien changé.
        assert_eq!(b.base.compter().unwrap().total, 2);
        drop(import);

        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan.images_renommees, ["chat (importée).png"]);
        assert_eq!(Bilan { images_renommees: vec![], ..bilan }, attendu);
        let pages = [
            "Commune|pareil|CAT|X,Y",
            "Nouvelle||Autre|",
            "ete (importée)|la leur|CAT|",
            "Été|la mienne||",
        ];
        assert_eq!(b.pages(), pages);
        assert_eq!(b.lire_image("chat.png"), "mon chat");
        assert_eq!(b.lire_image("chat (importée).png"), "leur chat");
        assert_eq!(b.lire_image("chien.png"), "chien");

        // Importer deux fois le même fichier n'ajoute rien de plus.
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan, Bilan { identiques: 3, ..Default::default() });
        assert_eq!(b.pages(), pages);
    }

    #[test]
    fn remplacer_puis_revenir_a_la_sauvegarde() {
        let mut a = Wiki::nouveau();
        a.page("Une", "la leur", "C", &["t"]);
        a.image("chat.png", "leur chat");
        let fichier = a.exporter();

        let mut b = Wiki::nouveau();
        b.page("Une", "la mienne", "D", &["u"]);
        b.page("Deux", "", "", &[]);
        b.image("chat.png", "mon chat");
        b.image("seule.png", "seule");
        let avant = b.pages();
        let (_, sauvegarde) = b.importer(&fichier, Mode::Remplacer);
        assert_eq!(b.pages(), a.pages());
        assert_eq!(b.base.categories().unwrap().len(), 1);
        assert_eq!(b.base.tags().unwrap().len(), 1);
        assert_eq!(b.lire_image("chat.png"), "leur chat");
        assert_eq!(b.lire_image("seule.png"), "seule");

        let copie = b.chemin("copie.db");
        fs::copy(sauvegarde, &copie).unwrap();
        b.importer(&copie, Mode::Remplacer);
        assert_eq!(b.pages(), avant);
        assert_eq!(b.lire_image("chat.png"), "mon chat");
    }

    #[test]
    fn une_base_copiee_a_la_main_s_importe() {
        let mut a = Wiki::nouveau();
        a.page("Une", "", "", &[]);
        let mut b = Wiki::nouveau();
        let (bilan, _) = b.importer(&a.chemin("wiki.db"), Mode::Ajouter);
        assert_eq!(bilan.nouvelles, 1);
    }

    #[test]
    fn un_ancien_export_s_importe() {
        let mut b = Wiki::nouveau();
        let fichier = b.chemin("ancien.db");
        creer_version_1(&fichier);
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan, Bilan { nouvelles: 1, ..Default::default() });
        assert_eq!(b.pages(), ["Été|texte|Cat|"]);
    }

    #[test]
    fn les_pages_journalieres_gardent_leur_jour() {
        let jour: NaiveDate = "2026-12-28".parse().unwrap();
        let journal = |contenu: &str| Saisie {
            titre: "Lundi".into(),
            contenu: contenu.into(),
            jour: Some(jour),
            ..Default::default()
        };
        let mut a = Wiki::nouveau();
        a.base.enregistrer(None, &journal("la leur")).unwrap();
        let fichier = a.exporter();

        // Deux PC peuvent avoir chacun leur page du même jour : aucune n'est
        // perdue, et les deux restent dans le journal.
        let mut b = Wiki::nouveau();
        let mienne = b.base.enregistrer(None, &journal("la mienne")).unwrap();
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan.renommees, ["Lundi (importée)"]);
        assert_eq!(b.base.compter().unwrap().journalieres, 2);
        assert_eq!(b.base.page_du_jour(jour).unwrap(), Some(mienne));
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan, Bilan { identiques: 1, ..Default::default() });
    }

    #[test]
    fn l_historique_suit_les_pages() {
        let mut a = Wiki::nouveau();
        a.page("Autre", "", "", &[]);
        let id = a.page("Une", "un", "Cat", &["x", "y"]);
        for contenu in ["deux", "trois"] {
            let saisie =
                Saisie { titre: "Une".into(), contenu: contenu.into(), ..Default::default() };
            a.base.enregistrer(Some(id), &saisie).unwrap();
        }
        let fichier = a.exporter();
        let sans_id = |versions: Vec<Version>| {
            versions.into_iter().map(|v| (v.saisie, v.modifie_le)).collect::<Vec<_>>()
        };
        let attendu = sans_id(a.base.versions(id).unwrap());
        assert_eq!(attendu.len(), 2);

        for mode in [Mode::Ajouter, Mode::Remplacer] {
            let mut b = Wiki::nouveau();
            b.page("À moi", "", "", &[]);
            b.importer(&fichier, mode);
            let filtre = Filtre { texte: "trois".into(), ..Default::default() };
            let page = b.base.rechercher(&filtre).unwrap()[0].id;
            assert_eq!(sans_id(b.base.versions(page).unwrap()), attendu);
        }
    }

    #[test]
    fn un_export_de_la_version_0_5_s_importe() {
        let mut a = Wiki::nouveau();
        a.page("Une", "texte", "Cat", &["x"]);
        let fichier = a.exporter();
        Connection::open(&fichier)
            .unwrap()
            .execute_batch("DROP TABLE versions; PRAGMA user_version = 2")
            .unwrap();
        let mut b = Wiki::nouveau();
        b.importer(&fichier, Mode::Ajouter);
        assert_eq!(b.pages(), ["Une|texte|Cat|x"]);
    }

    #[test]
    fn mauvais_fichiers_refuses() {
        let mut a = Wiki::nouveau();
        for i in 0..200 {
            a.page(&format!("Page {i}"), &"texte ".repeat(200), "", &[]);
        }
        let bon = fs::read(a.exporter()).unwrap();
        let mut b = Wiki::nouveau();
        b.page("Une", "", "", &[]);

        assert!(matches!(b.preparer(&b.chemin("absent.db")), Erreur::Fichier(..)));

        let fichier = b.chemin("essai.db");
        let mut abime = bon.clone();
        let milieu = abime.len() / 2;
        abime[milieu..milieu + 20_000].fill(0x55);
        for contenu in [&b""[..], b"pas une base", &bon[..bon.len() / 2], &abime] {
            fs::write(&fichier, contenu).unwrap();
            assert!(matches!(b.preparer(&fichier), Erreur::FichierInvalide));
        }

        let modifier = |sql: &str| {
            fs::write(&fichier, &bon).unwrap();
            Connection::open(&fichier).unwrap().execute_batch(sql).unwrap();
        };
        for sql in [
            "DROP TABLE page_tags",
            "ALTER TABLE pages DROP COLUMN contenu",
            "UPDATE pages SET titre = ' ' WHERE id = 1",
            "UPDATE pages SET jour = 'hier' WHERE id = 1",
            "DROP TABLE versions",
            "INSERT INTO versions (page_id, titre, contenu, categorie, tags, modifie_le)
             VALUES (1, ' ', '', '', '', 0)",
            "PRAGMA user_version = 0",
            "DROP TABLE images; CREATE TABLE images (x)",
        ] {
            modifier(sql);
            assert!(matches!(b.preparer(&fichier), Erreur::FichierInvalide), "{sql}");
        }
        modifier("PRAGMA user_version = 99");
        assert!(matches!(b.preparer(&fichier), Erreur::VersionTropRecente));

        assert_eq!(b.pages(), ["Une|||"]);
        assert!(!b.chemin("sauvegardes").exists());
    }

    #[test]
    fn un_import_interrompu_ne_change_aucune_page() {
        let mut a = Wiki::nouveau();
        a.page("Une", "la leur", "", &[]);
        a.image("chat.png", "chat");
        let fichier = a.exporter();
        let mut b = Wiki::nouveau();
        b.page("Une", "la mienne", "", &[]);
        // Un dossier occupe la place de l'image.
        fs::create_dir(b.chemin("images/chat.png")).unwrap();

        let import = Import::preparer(&mut b.base, &fichier).unwrap();
        let (images, sauvegardes) = (b.chemin("images"), b.chemin("sauvegardes"));
        let resultat = import.appliquer(&mut b.base, &images, &sauvegardes, Mode::Remplacer);
        assert!(matches!(resultat, Err(Erreur::Fichier(..))));
        assert_eq!(b.pages(), ["Une|la mienne||"]);
    }

    #[test]
    fn la_base_ouverte_n_est_pas_ecrasee() {
        let mut a = Wiki::nouveau();
        a.page("Une", "", "", &[]);
        let base = a.chemin("wiki.db");
        assert!(matches!(
            exporter(&a.base, &a.chemin("images"), &base),
            Err(Erreur::FichierDuWiki)
        ));
        assert_eq!(a.pages(), ["Une|||"]);
    }

    #[test]
    fn noms_d_images() {
        for nom in ["a.png", "sous dossier/B.JPEG", "é.webp", ".gif"] {
            assert!(nom_accepte(nom), "{nom}");
        }
        for nom in [
            "",
            "a",
            "a.exe",
            "a.png.",
            "../a.png",
            "./a.png",
            "/a.png",
            "a//b.png",
            "C:/a.png",
            r"..\a.png",
            "a.png:b.png",
            "a\0.png",
        ] {
            assert!(!nom_accepte(nom), "{nom}");
        }
    }

    #[test]
    fn titres_de_copie() {
        assert_eq!(titre_de_copie("A", 0), "A");
        assert_eq!(titre_de_copie("A", 1), "A (importée)");
        assert_eq!(titre_de_copie("A", 2), "A (importée 2)");
        let long = titre_de_copie(&"é".repeat(200), 12);
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with("é (importée 12)"));
        assert_eq!(nom_de_copie("a.b/c.png", 1), "a.b/c (importée).png");
    }
}
