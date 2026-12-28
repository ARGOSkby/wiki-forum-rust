//! Recherche des versions publiées sur GitHub, et remplacement de l'exécutable.

use std::{
    cmp::Reverse,
    fmt, fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig},
};

use crate::base;

const DERNIERE: &str = "https://api.github.com/repos/ARGOSkby/wiki-forum-rust/releases/latest";
const TOUTES: &str = "https://api.github.com/repos/ARGOSkby/wiki-forum-rust/releases?per_page=100";
/// Les versions d'avant n'ont pas de bouton pour revenir à la dernière.
const PREMIERE_AVEC_BOUTON: Numero = Numero([0, 10, 0]);
/// Nombre de versions précédentes proposées.
const PRECEDENTES_MAX: usize = 5;
const EXECUTABLE: &str = "wiki-forum.exe";
/// Bien plus que l'application : protège seulement la mémoire du PC.
const TAILLE_MAX: u64 = 200 * 1024 * 1024;

#[derive(Debug)]
pub enum Erreur {
    /// Aucune version publiée, ou le dépôt n'est pas public.
    AucuneVersion,
    /// GitHub limite le nombre de demandes par heure.
    TropDeDemandes,
    Reseau(ureq::Error),
    /// La version publiée n'a pas la forme prévue.
    VersionInvalide,
    /// Le fichier reçu n'est pas celui que GitHub annonce.
    FichierAbime,
    Remplacement(PathBuf, io::Error),
    /// La version demandée est en place, mais ne s'est pas lancée.
    Relance(io::Error),
}

impl fmt::Display for Erreur {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AucuneVersion => {
                write!(f, "Aucune version de l'application n'est accessible sur GitHub.")
            }
            Self::TropDeDemandes => {
                write!(f, "GitHub refuse la demande pour le moment. Réessayez dans une heure.")
            }
            Self::Reseau(e) => write!(
                f,
                "Impossible de joindre GitHub. Vérifiez la connexion à Internet, puis réessayez. \
                 ({e})"
            ),
            Self::VersionInvalide => {
                write!(f, "La version publiée ne contient pas l'application attendue.")
            }
            Self::FichierAbime => write!(
                f,
                "Le fichier téléchargé est abîmé. L'application n'a pas été modifiée. Réessayez."
            ),
            Self::Remplacement(dossier, e) => write!(
                f,
                "Impossible de remplacer l'application dans {}. Fermez ses autres fenêtres et \
                 vérifiez que vous pouvez écrire dans ce dossier. ({e})",
                dossier.display()
            ),
            Self::Relance(e) => write!(
                f,
                "La version demandée est installée, mais l'application n'a pas pu redémarrer. \
                 Fermez-la, puis rouvrez-la. ({e})"
            ),
        }
    }
}

impl From<ureq::Error> for Erreur {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(404) => Self::AucuneVersion,
            ureq::Error::StatusCode(403 | 429) => Self::TropDeDemandes,
            e => Self::Reseau(e),
        }
    }
}

type Resultat<T> = Result<T, Erreur>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Numero(pub [u32; 3]);

impl Numero {
    /// Lit « 1.2.3 » ou « v1.2.3 ».
    fn lire(texte: &str) -> Option<Self> {
        let nombres: Result<Vec<u32>, _> =
            texte.strip_prefix('v').unwrap_or(texte).split('.').map(str::parse).collect();
        Some(Self(nombres.ok()?.try_into().ok()?))
    }

    pub fn actuel() -> Self {
        Self::lire(env!("CARGO_PKG_VERSION")).expect("la version de Cargo.toml a trois nombres")
    }
}

impl fmt::Display for Numero {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// Une version de l'application, à télécharger.
#[derive(Clone, Debug, PartialEq)]
pub struct VersionPubliee {
    pub version: Numero,
    pub publiee_le: Option<DateTime<Utc>>,
    adresse: String,
    /// SHA-256 du `.zip`, en hexadécimal.
    empreinte: String,
}

/// Ce que GitHub répond, en partie.
#[derive(Deserialize)]
struct Publication {
    tag_name: String,
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Fichier>,
}

#[derive(Deserialize)]
struct Fichier {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// Cherche une version plus récente. `None` si celle-ci est la dernière.
pub fn chercher() -> Resultat<Option<VersionPubliee>> {
    chercher_a(DERNIERE, Numero::actuel())
}

fn chercher_a(adresse: &str, actuelle: Numero) -> Resultat<Option<VersionPubliee>> {
    let publication: Publication = lire(adresse)?;
    if publication.numero()? <= actuelle {
        return Ok(None);
    }
    publication.version().map(Some)
}

/// Versions auxquelles on peut revenir, de la plus récente à la plus ancienne.
/// Celles qui ne sauraient pas ouvrir le wiki actuel n'y sont pas.
pub fn precedentes() -> Resultat<Vec<VersionPubliee>> {
    let premiere = PREMIERE_AVEC_BOUTON.max(base::premiere_version_compatible());
    precedentes_a(TOUTES, premiere, Numero::actuel())
}

fn precedentes_a(
    adresse: &str,
    premiere: Numero,
    actuelle: Numero,
) -> Resultat<Vec<VersionPubliee>> {
    let publications: Vec<Publication> = lire(adresse)?;
    // Une publication sans l'application attendue n'empêche pas de proposer les autres.
    let mut versions: Vec<_> = publications
        .into_iter()
        .filter(|p| !p.prerelease)
        .filter_map(|p| p.version().ok())
        .filter(|v| premiere <= v.version && v.version < actuelle)
        .collect();
    versions.sort_by_key(|v| Reverse(v.version));
    versions.truncate(PRECEDENTES_MAX);
    Ok(versions)
}

fn lire<T: DeserializeOwned>(adresse: &str) -> Resultat<T> {
    let texte = client(Duration::from_secs(20))
        .get(adresse)
        .header("Accept", "application/vnd.github+json")
        .call()?
        .body_mut()
        .read_to_string()?;
    serde_json::from_str(&texte).map_err(|_| Erreur::VersionInvalide)
}

impl Publication {
    fn numero(&self) -> Resultat<Numero> {
        Numero::lire(&self.tag_name).ok_or(Erreur::VersionInvalide)
    }

    fn version(self) -> Resultat<VersionPubliee> {
        let version = self.numero()?;
        let nom = format!("wiki-forum-v{version}.zip");
        let fichier =
            self.assets.into_iter().find(|f| f.name == nom).ok_or(Erreur::VersionInvalide)?;
        let empreinte = fichier
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or(Erreur::VersionInvalide)?
            .to_owned();
        let date = self.published_at.and_then(|d| DateTime::parse_from_rfc3339(&d).ok());
        Ok(VersionPubliee {
            version,
            publiee_le: date.map(|d| d.to_utc()),
            adresse: fichier.browser_download_url,
            empreinte,
        })
    }
}

impl VersionPubliee {
    /// Télécharge cette version et la met à la place de `executable`, qui peut
    /// être en cours d'utilisation. En cas d'échec, il reste tel quel.
    pub fn installer(&self, executable: &Path) -> Resultat<()> {
        let archive = client(Duration::from_secs(600))
            .get(&self.adresse)
            .call()?
            .body_mut()
            .with_config()
            .limit(TAILLE_MAX)
            .read_to_vec()?;
        let empreinte: String =
            Sha256::digest(&archive).iter().map(|octet| format!("{octet:02x}")).collect();
        if !empreinte.eq_ignore_ascii_case(&self.empreinte) {
            return Err(Erreur::FichierAbime);
        }
        remplacer(executable, &extraire(&archive)?)
    }
}

fn client(duree_max: Duration) -> Agent {
    // Déprécié faute de résister aux ordinateurs quantiques, sans importance pour
    // un fichier public. La base en ligne utilise déjà cette bibliothèque.
    #[allow(deprecated)]
    let chiffrement = Arc::new(rustls::crypto::ring::default_provider());
    // Les certificats de Windows : certains antivirus y ajoutent le leur.
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(chiffrement)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(!cfg!(test))
        .user_agent("wiki-forum")
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(duree_max))
        .build()
        .into()
}

fn extraire(archive: &[u8]) -> Resultat<Vec<u8>> {
    let invalide = |_| Erreur::VersionInvalide;
    let mut archive = zip::ZipArchive::new(Cursor::new(archive)).map_err(invalide)?;
    let fichier = archive.by_name(EXECUTABLE).map_err(invalide)?;
    let mut contenu = Vec::new();
    fichier.take(TAILLE_MAX).read_to_end(&mut contenu).map_err(|_| Erreur::FichierAbime)?;
    // Tout exécutable de Windows commence ainsi.
    if contenu.starts_with(b"MZ") { Ok(contenu) } else { Err(Erreur::VersionInvalide) }
}

/// Windows interdit de modifier un exécutable en cours d'utilisation, mais
/// permet de le renommer.
fn remplacer(executable: &Path, contenu: &[u8]) -> Resultat<()> {
    let dossier = executable.parent().unwrap_or(Path::new(""));
    let echec = |e| Erreur::Remplacement(dossier.to_owned(), e);
    let mut nouveau = NamedTempFile::new_in(dossier).map_err(echec)?;
    nouveau.write_all(contenu).map_err(echec)?;
    nouveau.as_file().sync_all().map_err(echec)?;
    let ancien = ancien(executable);
    fs::rename(executable, &ancien).map_err(echec)?;
    if let Err(e) = nouveau.persist(executable) {
        // Sans cela, il n'y aurait plus d'application du tout.
        let _ = fs::rename(&ancien, executable);
        return Err(echec(e.error));
    }
    Ok(())
}

/// Nom provisoire de la version remplacée.
fn ancien(executable: &Path) -> PathBuf {
    executable.with_extension("ancien")
}

pub fn relancer(executable: &Path) -> Resultat<()> {
    Command::new(executable).spawn().map(drop).map_err(Erreur::Relance)
}

/// Supprime la version remplacée, dès que sa fenêtre s'est fermée.
pub fn nettoyer(executable: &Path) {
    let ancien = ancien(executable);
    if !ancien.is_file() {
        return;
    }
    thread::spawn(move || {
        for _ in 0..60 {
            if fs::remove_file(&ancien).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
    };

    use zip::write::SimpleFileOptions;

    use super::*;

    /// Répond la même chose à une seule demande, et renvoie son adresse.
    fn serveur(statut: &str, corps: Vec<u8>) -> String {
        let ecoute = TcpListener::bind("127.0.0.1:0").unwrap();
        let adresse = format!("http://{}/", ecoute.local_addr().unwrap());
        let entete = format!("HTTP/1.1 {statut}\r\nContent-Length: {}\r\n\r\n", corps.len());
        thread::spawn(move || {
            let (mut client, _) = ecoute.accept().unwrap();
            let lignes = BufReader::new(client.try_clone().unwrap()).lines();
            lignes.map_while(Result::ok).take_while(|ligne| !ligne.is_empty()).for_each(drop);
            client.write_all(entete.as_bytes()).unwrap();
            client.write_all(&corps).unwrap();
        });
        adresse
    }

    fn publication(version: &str, fichier: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": version,
            "published_at": "2026-12-28T14:26:54Z",
            "prerelease": false,
            "assets": [{
                "name": fichier,
                "browser_download_url": "https://exemple.fr/a.zip",
                "digest": "sha256:abcd",
            }],
        })
    }

    fn corps(version: &str, fichier: &str) -> Vec<u8> {
        publication(version, fichier).to_string().into_bytes()
    }

    fn archive(nom: &str, contenu: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive.start_file(nom, SimpleFileOptions::default()).unwrap();
        archive.write_all(contenu).unwrap();
        archive.finish().unwrap().into_inner()
    }

    fn mise_a_jour(archive: Vec<u8>) -> VersionPubliee {
        let empreinte = Sha256::digest(&archive).iter().map(|o| format!("{o:02x}")).collect();
        let version = Numero([1, 0, 0]);
        VersionPubliee { version, publiee_le: None, adresse: serveur("200 OK", archive), empreinte }
    }

    #[test]
    fn numeros() {
        let lire = |texte| Numero::lire(texte).unwrap();
        assert!(lire("v0.10.0") > lire("0.9.12"));
        assert_eq!(lire("v0.8.1").to_string(), "0.8.1");
        for texte in ["", "v1.2", "1.2.3.4", "1.2.3-beta"] {
            assert_eq!(Numero::lire(texte), None, "{texte}");
        }
    }

    #[test]
    fn recherche() {
        let chercher = |statut, corps| chercher_a(&serveur(statut, corps), Numero([0, 9, 0]));
        let trouvee = chercher("200 OK", corps("v0.10.0", "wiki-forum-v0.10.0.zip"));
        let trouvee = trouvee.unwrap().unwrap();
        assert_eq!(trouvee.version, Numero([0, 10, 0]));
        assert_eq!((&*trouvee.adresse, &*trouvee.empreinte), ("https://exemple.fr/a.zip", "abcd"));

        for version in ["v0.9.0", "v0.8.1"] {
            assert_eq!(chercher("200 OK", corps(version, "a.zip")).unwrap(), None);
        }
        let autre_fichier = chercher("200 OK", corps("v0.10.0", "a.zip"));
        assert!(matches!(autre_fichier, Err(Erreur::VersionInvalide)));
        assert!(matches!(chercher("200 OK", b"?".into()), Err(Erreur::VersionInvalide)));
        assert!(matches!(chercher("404 Not Found", vec![]), Err(Erreur::AucuneVersion)));
        assert!(matches!(chercher("403 Forbidden", vec![]), Err(Erreur::TropDeDemandes)));
        let ferme = chercher_a("http://127.0.0.1:1/", Numero([0, 9, 0]));
        assert!(matches!(ferme, Err(Erreur::Reseau(_))));
    }

    #[test]
    fn versions_precedentes() {
        let (premiere, actuelle) = (Numero([0, 10, 0]), Numero([0, 12, 0]));
        let chercher = |liste: Vec<serde_json::Value>| {
            let corps = serde_json::Value::from(liste).to_string().into_bytes();
            let versions = precedentes_a(&serveur("200 OK", corps), premiere, actuelle).unwrap();
            versions.into_iter().map(|v| v.version.to_string()).collect::<Vec<_>>()
        };
        let normale = |v: &str| publication(&format!("v{v}"), &format!("wiki-forum-v{v}.zip"));

        // Ni la version actuelle, ni les plus récentes, ni les trop anciennes.
        let numeros = ["0.9.0", "0.10.0", "0.10.2", "0.13.0", "0.12.0", "0.11.0", "0.10.1"];
        let mut liste: Vec<_> = numeros.into_iter().map(normale).collect();
        assert_eq!(chercher(liste.clone()), ["0.11.0", "0.10.2", "0.10.1", "0.10.0"]);

        // Une publication inutilisable ne cache pas les autres.
        liste[5]["prerelease"] = true.into();
        liste[2]["assets"] = serde_json::json!([]);
        liste.push(publication("essai", "a.zip"));
        assert_eq!(chercher(liste), ["0.10.1", "0.10.0"]);

        let nombreuses = (0..9).map(|n| normale(&format!("0.11.{n}"))).collect();
        assert_eq!(chercher(nombreuses), ["0.11.8", "0.11.7", "0.11.6", "0.11.5", "0.11.4"]);
        assert!(chercher(vec![]).is_empty());

        let refusee = precedentes_a(&serveur("403 Forbidden", vec![]), premiere, actuelle);
        assert!(matches!(refusee, Err(Erreur::TropDeDemandes)));
    }

    /// Vérifie avec le vrai GitHub que Windows accepte son certificat. Depuis
    /// GitHub Actions, la limite de demandes est parfois déjà atteinte.
    #[cfg(windows)]
    #[test]
    fn recherche_sur_github() {
        let resultat = chercher_a(DERNIERE, Numero([0, 0, 0]));
        assert!(matches!(resultat, Ok(Some(_)) | Err(Erreur::TropDeDemandes)), "{resultat:?}");
        match precedentes_a(TOUTES, PREMIERE_AVEC_BOUTON, Numero([0, 10, 2])) {
            Ok(versions) => {
                let numeros: Vec<_> = versions.iter().map(|v| v.version.to_string()).collect();
                assert_eq!(numeros, ["0.10.1", "0.10.0"]);
                assert!(versions.iter().all(|v| v.publiee_le.is_some()));
            }
            Err(e) => assert!(matches!(e, Erreur::TropDeDemandes), "{e:?}"),
        }
    }

    #[test]
    fn installation() {
        let dossier = tempfile::tempdir().unwrap();
        let executable = dossier.path().join("Mon wiki.exe");
        fs::write(&executable, "ancienne").unwrap();
        // Reste d'une mise à jour précédente.
        fs::write(ancien(&executable), "très ancienne").unwrap();

        mise_a_jour(archive(EXECUTABLE, b"MZ nouvelle")).installer(&executable).unwrap();
        assert_eq!(fs::read(&executable).unwrap(), b"MZ nouvelle");
        assert_eq!(fs::read(ancien(&executable)).unwrap(), b"ancienne");
        assert_eq!(fs::read_dir(dossier.path()).unwrap().count(), 2);
    }

    #[test]
    fn echec_sans_changement() {
        let dossier = tempfile::tempdir().unwrap();
        let executable = dossier.path().join(EXECUTABLE);
        fs::write(&executable, "ancienne").unwrap();

        let mut abimee = mise_a_jour(archive(EXECUTABLE, b"MZ"));
        abimee.empreinte = "00".into();
        assert!(matches!(abimee.installer(&executable), Err(Erreur::FichierAbime)));
        for archive in [archive("autre.exe", b"MZ"), archive(EXECUTABLE, b"?"), b"?".into()] {
            let resultat = mise_a_jour(archive).installer(&executable);
            assert!(matches!(resultat, Err(Erreur::VersionInvalide)));
        }
        let absent = dossier.path().join("absent/wiki-forum.exe");
        let resultat = mise_a_jour(archive(EXECUTABLE, b"MZ")).installer(&absent);
        assert!(matches!(resultat, Err(Erreur::Remplacement(..))));

        assert_eq!(fs::read(&executable).unwrap(), b"ancienne");
        assert_eq!(fs::read_dir(dossier.path()).unwrap().count(), 1);
    }
}
