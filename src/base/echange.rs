//! Export et import de tout le wiki dans un seul fichier.
//!
//! Le fichier exporté est une base du wiki à laquelle s'ajoute une table
//! `images`. Un `wiki.db` copié à la main s'importe donc aussi, sans images.

use std::{
    borrow::Cow,
    collections::HashSet,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

use chrono::Local;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use tempfile::NamedTempFile;

use super::*;
use crate::images::EXTENSIONS;

const TABLE_IMAGES: &str = "
CREATE TABLE images (
    nom     VARCHAR(255) PRIMARY KEY, -- chemin relatif, séparé par des « / »
    contenu LONGBLOB NOT NULL
)";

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
    /// Titres des pages importées où le nom d'une image reste à corriger.
    pub pages_a_corriger: Vec<String>,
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
    let copie = match &base.moteur {
        Moteur::Sqlite(connexion) => {
            connexion.execute("VACUUM INTO ?1", [chemin])?;
            Base { moteur: Moteur::Sqlite(Connection::open(&provisoire)?) }
        }
        Moteur::Mysql(_) => Base::ouvrir(&provisoire)?,
    }
    .moteur;
    let resultat = copie.transaction(|| {
        if base.est_en_ligne() {
            let pages = base.moteur.transaction(|| lire_pages_et_versions(&base.moteur, true))?;
            let copies = pages.iter().map(|(page, versions)| {
                let (titre, cle) = titre_et_cle(&page.titre)?;
                let contenu = Cow::Borrowed(&*page.contenu);
                Ok(Copie { titre, cle, contenu, page, versions: Cow::Borrowed(versions) })
            });
            inserer_pages(&copie, &copies.collect::<Resultat<Vec<_>>>()?)?;
        }
        copie.executer("DROP TABLE IF EXISTS images", vec![])?;
        copie.executer(TABLE_IMAGES, vec![])?;
        let noms = base.noms_des_images(images)?;
        for nom in &noms {
            let contenu = base.lire_image(images, nom)?;
            let sql = "INSERT INTO images (nom, contenu) VALUES (?, ?)";
            copie.executer(sql, valeurs![nom, contenu.as_slice()])?;
        }
        let pages = copie.valeur("SELECT COUNT(*) FROM pages", vec![])?;
        Ok((pages.unwrap_or(0), noms.len() as u32))
    })?;
    if let Moteur::Sqlite(connexion) = copie {
        connexion.close().map_err(|(_, e)| e)?;
    }

    provisoire.persist(destination).map_err(|e| Erreur::Fichier(destination.into(), e.error))?;
    Ok(resultat)
}

/// Une page du fichier et ses anciennes versions, dans l'ordre.
type PageEtVersions = (Page, Vec<Version>);

/// Un fichier prêt à être importé, déjà vérifié.
pub struct Import {
    source: Moteur,
    pages: Vec<PageEtVersions>,
    /// Nom du fichier, pour l'affichage.
    pub nom: String,
    pub images: u32,
    /// Ce que ferait [`Mode::Ajouter`].
    pub ajout: Bilan,
}

impl Import {
    /// Lit et vérifie le fichier, sans rien changer au wiki.
    pub fn preparer(base: &Base, fichier: &Path) -> Resultat<Self> {
        // SQLite n'expliquerait pas pourquoi le fichier ne s'ouvre pas.
        File::open(fichier).map_err(sur(fichier))?;
        let source = Connection::open_with_flags(
            fichier,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        source.busy_timeout(Duration::from_secs(5))?;
        let source = Moteur::Sqlite(source);
        let (pages, images) = lire_source(&source).map_err(|erreur| match erreur {
            Erreur::Sqlite(e) if est_un_defaut_du_fichier(&e) => Erreur::FichierInvalide,
            Erreur::TitreVide | Erreur::NomTropLong(_) | Erreur::ValeurInattendue => {
                Erreur::FichierInvalide
            }
            erreur => erreur,
        })?;

        let ajout = prevoir(&lire_pages(&base.moteur)?, &pages)?.bilan;

        let nom = fichier.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Self { source, pages, nom, images, ajout })
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    /// Importe le fichier après avoir exporté le wiki actuel dans
    /// `sauvegardes`. Renvoie le bilan et le chemin de cette sauvegarde.
    pub fn appliquer(
        &self,
        base: &Base,
        images: &Path,
        sauvegardes: &Path,
        mode: Mode,
    ) -> Resultat<(Bilan, PathBuf)> {
        fs::create_dir_all(sauvegardes).map_err(sur(sauvegardes))?;
        let nom = Local::now().format("avant-import %Y-%m-%d %Hh%Mm%S.db").to_string();
        let sauvegarde = sauvegardes.join(nom);
        exporter(base, images, &sauvegarde)?;

        Ok((self.fusionner(base, images, mode)?, sauvegarde))
    }

    /// Importe le fichier sans rien sauvegarder.
    pub fn fusionner(&self, base: &Base, images: &Path, mode: Mode) -> Resultat<Bilan> {
        // Les pages ne sont validées qu'une fois les images en place : en cas
        // d'erreur, elles restent toutes comme avant.
        let moteur = &base.moteur;
        moteur.transaction(|| {
            let existantes = match mode {
                Mode::Ajouter => lire_pages(moteur)?,
                Mode::Remplacer => {
                    for table in ["page_tags", "pages", "categories", "tags"] {
                        moteur.executer(&format!("DELETE FROM {table}"), vec![])?;
                    }
                    Vec::new()
                }
            };
            let Prevision { mut bilan, mut copies, titres } = prevoir(&existantes, &self.pages)?;
            let images = self.copier_images(base, images, mode, &mut bilan)?;
            for copie in &mut copies {
                if copie.suivre_les_noms(&titres, &images) {
                    bilan.pages_a_corriger.push(copie.titre.clone());
                }
            }
            inserer_pages(moteur, &copies)?;
            Ok(bilan)
        })
    }

    /// Les images du wiki absentes du fichier sont gardées dans tous les cas.
    /// Renvoie le nouveau nom de celles qui en ont changé, d'après l'ancien en
    /// minuscules, car Windows ignore la casse des fichiers.
    fn copier_images(
        &self,
        base: &Base,
        images: &Path,
        mode: Mode,
        bilan: &mut Bilan,
    ) -> Resultat<HashMap<String, String>> {
        let mut renommees = HashMap::new();
        if self.images == 0 {
            return Ok(renommees);
        }
        let noms: Vec<String> = self.source.colonne("SELECT nom FROM images ORDER BY nom")?;
        for nom in noms {
            if !nom_accepte(&nom) || (base.est_en_ligne() && en_ligne::nom_d_image_trop_long(&nom))
            {
                bilan.images_ignorees += 1;
                continue;
            }
            let contenu: Vec<u8> = self
                .source
                .valeur("SELECT contenu FROM images WHERE nom = ?", valeurs![&nom])?
                .ok_or(Erreur::FichierInvalide)?;
            for essai in 0.. {
                let candidat = nom_de_copie(&nom, essai);
                let existante = base.meme_image(images, &candidat, &contenu)?;
                if existante == Some(false) && mode == Mode::Ajouter {
                    continue;
                }
                if existante != Some(true) {
                    base.ecrire_image(images, &candidat, &contenu)?;
                    if essai > 0 {
                        bilan.images_renommees.push(candidat.clone());
                    }
                }
                if essai > 0 {
                    renommees.insert(nom.to_lowercase(), candidat);
                }
                break;
            }
        }
        Ok(renommees)
    }
}

/// Images du wiki : dans `dossier`, ou dans la base en ligne, `dossier` n'en
/// étant alors qu'une copie.
impl Base {
    fn noms_des_images(&self, dossier: &Path) -> Resultat<Vec<String>> {
        if self.est_en_ligne() {
            en_ligne::noms_des_images(&self.moteur)
        } else {
            lister_images(dossier)
        }
    }

    fn lire_image(&self, dossier: &Path, nom: &str) -> Resultat<Vec<u8>> {
        let chemin = dossier.join(nom);
        if self.est_en_ligne() {
            let absente = || Erreur::Fichier(chemin, io::ErrorKind::NotFound.into());
            en_ligne::lire_image(&self.moteur, nom)?.ok_or_else(absente)
        } else {
            fs::read(&chemin).map_err(sur(&chemin))
        }
    }

    /// `None` si aucune image n'a ce nom, sinon si c'est la même.
    pub fn meme_image(&self, dossier: &Path, nom: &str, contenu: &[u8]) -> Resultat<Option<bool>> {
        if self.est_en_ligne() {
            return en_ligne::meme_image(&self.moteur, nom, contenu);
        }
        let chemin = dossier.join(nom);
        if !chemin.exists() {
            return Ok(None);
        }
        Ok(Some(fs::read(&chemin).map_err(sur(&chemin))? == contenu))
    }

    /// Remplace l'image de ce nom s'il y en a une.
    pub fn ecrire_image(&self, dossier: &Path, nom: &str, contenu: &[u8]) -> Resultat<()> {
        if self.est_en_ligne() {
            en_ligne::ecrire_image(&self.moteur, nom, contenu)?;
        }
        ecrire(&dossier.join(nom), contenu)
    }
}

/// Pages du fichier et nombre d'images, après contrôle de son contenu.
fn lire_source(source: &Moteur) -> Resultat<(Vec<PageEtVersions>, u32)> {
    let tables: HashSet<String> =
        source.colonne("SELECT name FROM sqlite_schema WHERE type = 'table'")?;
    if !["pages", "categories", "tags", "page_tags"].iter().all(|t| tables.contains(*t)) {
        return Err(Erreur::FichierInvalide);
    }
    match source.valeur("PRAGMA user_version", vec![])?.unwrap_or(0) {
        VERSION_SCHEMA if tables.contains("versions") => {}
        // Avant l'historique des pages.
        2 => {}
        // Avant les pages journalières. Le fichier est en lecture seule : cette
        // vue, qui passe avant la table, lui ajoute la colonne manquante.
        1 => source
            .executer("CREATE TEMP VIEW pages AS SELECT *, NULL AS jour FROM main.pages", vec![])?,
        version if version > VERSION_SCHEMA => return Err(Erreur::VersionTropRecente),
        _ => return Err(Erreur::FichierInvalide),
    }
    let etat: Option<String> = source.valeur("PRAGMA quick_check(1)", vec![])?;
    if etat.as_deref() != Some("ok") {
        return Err(Erreur::FichierInvalide);
    }

    let pages = lire_pages_et_versions(source, tables.contains("versions"))?;
    for (page, versions) in &pages {
        titre_et_cle(&page.titre)?;
        for etiquette in page.categorie.iter().chain(&page.tags) {
            verifier_longueur(&etiquette.nom)?;
        }
        for Version { saisie, .. } in versions {
            titre_et_cle(&saisie.titre)?;
            for nom in std::iter::once(&saisie.categorie).chain(&saisie.tags) {
                verifier_longueur(nom)?;
            }
        }
    }
    let images = if tables.contains("images") {
        // Échoue si ce n'est pas la table attendue.
        source.valeur("SELECT COUNT(nom) FROM images WHERE contenu NOTNULL", vec![])?
    } else {
        None
    };
    Ok((pages, images.unwrap_or(0)))
}

fn lire_pages_et_versions(moteur: &Moteur, historique: bool) -> Resultat<Vec<PageEtVersions>> {
    let mut versions = if historique { lire_versions(moteur)? } else { HashMap::new() };
    let pages = lire_pages(moteur)?.into_iter();
    Ok(pages
        .map(|page| {
            let versions = versions.remove(&page.id).unwrap_or_default();
            (page, versions)
        })
        .collect())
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

/// Une page à insérer, sous un titre qui peut différer du sien.
struct Copie<'a> {
    titre: String,
    cle: String,
    /// Celui de la page, où les noms qui ont changé sont corrigés.
    contenu: Cow<'a, str>,
    page: &'a Page,
    versions: Cow<'a, [Version]>,
}

impl Copie<'_> {
    /// Corrige les liens et les images de la page et de son historique. Renvoie
    /// vrai s'il reste une image à corriger à la main dans la page.
    fn suivre_les_noms(
        &mut self,
        titres: &HashMap<String, String>,
        images: &HashMap<String, String>,
    ) -> bool {
        if titres.is_empty() && images.is_empty() {
            return false;
        }
        let corriger = |contenu: &str| {
            let liens = markdown::corriger_liens(contenu, |cle| titres.get(cle).map(|t| &**t));
            let contenu = liens.as_deref().unwrap_or(contenu);
            markdown::corriger_images(contenu, |nom| images.get(&nom.to_lowercase()).cloned())
        };
        let (contenu, reste) = corriger(&self.contenu);
        self.contenu = Cow::Owned(contenu);
        if !self.versions.is_empty() {
            for version in self.versions.to_mut() {
                version.saisie.contenu = corriger(&version.saisie.contenu).0;
            }
        }
        reste
    }
}

/// Ce que ferait un import.
struct Prevision<'a> {
    bilan: Bilan,
    copies: Vec<Copie<'a>>,
    /// Titre dans le wiki des pages qui en changent, d'après leur clé d'origine.
    titres: HashMap<String, String>,
}

/// Décide quelles pages ajouter, et sous quels titres, sans jamais toucher à
/// celles qui existent.
fn prevoir<'a>(existantes: &'a [Page], pages: &'a [PageEtVersions]) -> Resultat<Prevision<'a>> {
    let mut bilan = Bilan::default();
    let mut copies = Vec::new();
    let mut titres = HashMap::new();
    let mut occupees: HashMap<String, &Page> =
        existantes.iter().map(|page| (texte::cle(&page.titre), page)).collect();
    'pages: for (page, versions) in pages {
        for essai in 0.. {
            let (titre, cle) = titre_et_cle(&titre_de_copie(&page.titre, essai))?;
            let homonyme = occupees.get(&cle);
            if homonyme.is_some_and(|homonyme| !meme_contenu(homonyme, page)) {
                continue;
            }
            if essai > 0 {
                titres.insert(texte::cle(&page.titre), titre.clone());
            }
            if homonyme.is_some() {
                bilan.identiques += 1;
                continue 'pages;
            }
            if essai == 0 {
                bilan.nouvelles += 1;
            } else {
                bilan.renommees.push(titre.clone());
            }
            occupees.insert(cle.clone(), page);
            let contenu = Cow::Borrowed(&*page.contenu);
            copies.push(Copie { titre, cle, contenu, page, versions: Cow::Borrowed(versions) });
            continue 'pages;
        }
    }
    Ok(Prevision { bilan, copies, titres })
}

/// Insère les pages, avec leurs étiquettes et leur historique, en peu de
/// requêtes.
fn inserer_pages(moteur: &Moteur, copies: &[Copie]) -> Resultat<()> {
    let pages = || copies.iter().map(|copie| copie.page);
    let categories = creer_etiquettes(moteur, "categories", pages().flat_map(|p| &p.categorie))?;
    let tags = creer_etiquettes(moteur, "tags", pages().flat_map(|p| &p.tags))?;

    let lignes = copies.iter().map(|Copie { titre, cle, contenu, page, .. }| {
        let categorie = page.categorie.as_ref().and_then(|c| categories.get(&texte::cle(&c.nom)));
        valeurs![
            titre,
            cle,
            &**contenu,
            plier(contenu),
            categorie.copied(),
            page.jour,
            page.cree_le.timestamp(),
            page.modifie_le.timestamp()
        ]
    });
    moteur.inserer_lot(
        "INSERT INTO pages
             (titre, cle, contenu, contenu_cle, categorie_id, jour, cree_le, modifie_le)",
        lignes.collect(),
    )?;

    let ids = ids_par_cle(moteur, "pages")?;
    let mut liens = Vec::new();
    let mut anciennes = Vec::new();
    for Copie { cle, page, versions, .. } in copies {
        let id = *ids.get(cle).ok_or(Erreur::PageIntrouvable)?;
        let uniques: BTreeSet<i64> =
            page.tags.iter().filter_map(|t| tags.get(&texte::cle(&t.nom)).copied()).collect();
        liens.extend(uniques.into_iter().map(|tag| valeurs![id, tag]));
        anciennes.extend(versions.iter().map(|v| (id, &v.saisie, v.modifie_le)));
    }
    moteur.inserer_lot("INSERT INTO page_tags (page_id, tag_id)", liens)?;
    ajouter_versions(moteur, anciennes)
}

/// Crée les catégories ou les tags qui manquent, et renvoie tous les ids.
fn creer_etiquettes<'a>(
    moteur: &Moteur,
    table: &str,
    etiquettes: impl Iterator<Item = &'a Etiquette>,
) -> Resultat<HashMap<String, i64>> {
    let existantes = ids_par_cle(moteur, table)?;
    let mut vues = HashSet::new();
    let mut nouvelles = Vec::new();
    for etiquette in etiquettes {
        let nom = nettoyer(&etiquette.nom);
        let cle = plier(&nom);
        if !cle.is_empty() && !existantes.contains_key(&cle) && vues.insert(cle.clone()) {
            verifier_longueur(&nom)?;
            nouvelles.push(valeurs![nom, cle]);
        }
    }
    if nouvelles.is_empty() {
        return Ok(existantes);
    }
    moteur.inserer_lot(&format!("INSERT INTO {table} (nom, cle)"), nouvelles)?;
    ids_par_cle(moteur, table)
}

fn meme_contenu(a: &Page, b: &Page) -> bool {
    let categorie = |page: &Page| page.categorie.as_ref().map(|c| plier(&c.nom));
    let tags = |page: &Page| page.tags.iter().map(|t| plier(&t.nom)).collect::<HashSet<_>>();
    a.jour == b.jour
        && categorie(a) == categorie(b)
        && tags(a) == tags(b)
        && meme_texte(&a.contenu, &b.contenu)
}

/// Vrai si seuls diffèrent les noms qu'un import a corrigés dans l'un des deux :
/// importer deux fois le même fichier doit retrouver les mêmes pages.
fn meme_texte(a: &str, b: &str) -> bool {
    let corrige = |texte: &str| texte.contains("(importée");
    let comparable = |texte| markdown::forme_comparable(texte, sans_suffixe);
    a == b || ((corrige(a) || corrige(b)) && comparable(a) == comparable(b))
}

/// Nom d'origine d'une page, d'après sa clé, ou d'une image renommée par
/// [`suffixe_de_copie`].
fn sans_suffixe(nom: &str) -> String {
    let (base, extension) = match nom.rfind(").") {
        Some(fin) => nom.split_at(fin + 1),
        None => (nom, ""),
    };
    let origine = base.strip_suffix(')').and_then(|debut| {
        let (origine, suffixe) = debut.rsplit_once(" (")?;
        let numero =
            suffixe.strip_prefix("importée").or_else(|| suffixe.strip_prefix("importee"))?;
        let valide = numero.is_empty()
            || numero.strip_prefix(' ').is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()));
        valide.then_some(origine)
    });
    format!("{}{extension}", origine.unwrap_or(base))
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
/// nom que Windows accepte. Seules les images que les pages savent afficher sont
/// échangées : un fichier importé ne peut pas déposer autre chose, comme un
/// programme.
pub fn nom_accepte(nom: &str) -> bool {
    let partie_acceptee = |partie: &str| {
        !partie.is_empty()
            && !partie.ends_with(['.', ' '])
            && !partie.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !partie.contains(char::is_control)
    };
    nom.split('/').all(partie_acceptee)
        && nom
            .rsplit_once('.')
            .is_some_and(|(_, extension)| EXTENSIONS.contains(&&*extension.to_ascii_lowercase()))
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

pub fn ecrire(chemin: &Path, contenu: &[u8]) -> Resultat<()> {
    let dossier = chemin.parent().unwrap_or(Path::new(""));
    fs::create_dir_all(dossier).map_err(sur(dossier))?;
    let mut provisoire = NamedTempFile::new_in(dossier).map_err(sur(dossier))?;
    provisoire.write_all(contenu).map_err(sur(chemin))?;
    // Sinon, une coupure de courant peut laisser un fichier vide à sa place.
    provisoire.as_file().sync_all().map_err(sur(chemin))?;
    provisoire.persist(chemin).map_err(|e| Erreur::Fichier(chemin.into(), e.error))?;
    Ok(())
}

fn est_la_base(base: &Base, chemin: &Path) -> bool {
    let reel = |chemin: &Path| fs::canonicalize(chemin).ok();
    let Moteur::Sqlite(connexion) = &base.moteur else { return false };
    let actuelle = connexion.path().and_then(|p| reel(Path::new(p)));
    actuelle.is_some() && actuelle == reel(chemin)
}

pub fn sur(chemin: &Path) -> impl FnOnce(io::Error) -> Erreur {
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

        fn saisie(&self, id: i64) -> Saisie {
            self.base.lire(id).unwrap().saisie()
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
            let import = Import::preparer(&self.base, fichier).unwrap();
            let (images, sauvegardes) = (self.chemin("images"), self.chemin("sauvegardes"));
            import.appliquer(&self.base, &images, &sauvegardes, mode).unwrap()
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
            Import::preparer(&self.base, fichier).err().expect("le fichier devrait être refusé")
        }
    }

    #[test]
    fn aller_retour_complet() {
        let mut a = Wiki::nouveau();
        let id = a.page("Été", "![](chat.png)", "Voyages", &["mer", "Soleil"]);
        a.page("Vide", "", "", &[]);
        a.base
            .moteur
            .executer(
                "UPDATE pages SET cree_le = 1000, modifie_le = 2000 WHERE id = ?",
                valeurs![id],
            )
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
        let import = Import::preparer(&b.base, &fichier).unwrap();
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
    fn les_pages_importees_suivent_leurs_noms() {
        let mut a = Wiki::nouveau();
        let id = a.page("Été", "![](CHAT.png) [[ete|x]] [[Voisine]]", "", &[]);
        let saisie = Saisie { contenu: "fin [[Été]] ![](chat.png)".into(), ..a.saisie(id) };
        a.base.enregistrer(Some(id), &saisie).unwrap();
        a.page("Voisine", "[[ÉTÉ]] ![](<chat.png>) ![](chien.png)", "", &[]);
        a.page("Note", "![x][n]\n\n[n]: chat.png", "", &[]);
        a.image("chat.png", "leur chat");
        a.image("chien.png", "chien");
        let fichier = a.exporter();

        let mut b = Wiki::nouveau();
        b.page("Été", "la mienne [[Été]] ![](chat.png)", "", &[]);
        b.image("chat.png", "mon chat");
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan.pages_a_corriger, ["Note"]);
        let pages = [
            "Note|![x][n]\n\n[n]: chat.png||",
            "Voisine|[[Été (importée)]] ![](<chat%20(importée).png>) ![](chien.png)||",
            "Été (importée)|fin [[Été (importée)]] ![](chat%20(importée).png)||",
            "Été|la mienne [[Été]] ![](chat.png)||",
        ];
        assert_eq!(b.pages(), pages);
        let importee = b.base.page_titree("Été (importée)").unwrap().unwrap();
        assert_eq!(
            b.base.versions(importee).unwrap()[0].saisie.contenu,
            "![](chat%20(importée).png) [[Été (importée)|x]] [[Voisine]]"
        );
        assert_eq!(b.base.renvois(&b.base.lire(importee).unwrap()).unwrap().len(), 1);

        // Le même fichier ne contient plus rien de nouveau.
        let (bilan, _) = b.importer(&fichier, Mode::Ajouter);
        assert_eq!(bilan, Bilan { identiques: 3, ..Default::default() });
        // Une page ajoutée depuis suit aussi les noms déjà donnés.
        a.page("Zoo", "[[Été]] ![](chat.png)", "", &[]);
        b.importer(&a.exporter(), Mode::Ajouter);
        assert_eq!(b.pages()[2], "Zoo|[[Été (importée)]] ![](chat%20(importée).png)||");
        assert_eq!(b.pages().len(), 5);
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

        let import = Import::preparer(&b.base, &fichier).unwrap();
        let (images, sauvegardes) = (b.chemin("images"), b.chemin("sauvegardes"));
        let resultat = import.appliquer(&b.base, &images, &sauvegardes, Mode::Remplacer);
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
        for nom in ["a", "a (b)", "a.b/c.png", "a (b).png", "a (importée x)"] {
            assert_eq!(sans_suffixe(nom), nom);
        }
        for (nom, origine) in [
            ("a (importee)", "a"),
            ("a (importee) (importee 12)", "a (importee)"),
            ("a.b/c (importée 2).png", "a.b/c.png"),
        ] {
            assert_eq!(sans_suffixe(nom), origine);
        }
    }
}
