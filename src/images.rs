//! Copie dans le wiki des images choisies depuis l'éditeur.

use std::{fs, io::Cursor, path::Path};

use image::{ImageFormat, ImageReader};
use unicode_normalization::UnicodeNormalization;

use crate::{
    base::{Base, Erreur, Resultat, echange::sur},
    texte::nettoyer,
};

/// Formats que les pages savent afficher.
pub const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// Au-delà, certaines cartes graphiques ne peuvent pas afficher l'image, et
/// l'application s'arrêterait.
const COTE_MAX: u32 = 8192;

const LONGUEUR_MAX_NOM: usize = 100;

/// Copie l'image dans le wiki, sans jamais remplacer une autre image, et
/// renvoie le Markdown qui l'affiche. `dossier` est celui des images.
pub fn ajouter(base: &Base, dossier: &Path, fichier: &Path) -> Resultat<String> {
    let contenu = fs::read(fichier).map_err(sur(fichier))?;
    let nom = fichier.file_name().unwrap_or_default().to_string_lossy();
    let extension = verifier(&contenu, &nom)?;

    let origine = fichier.file_stem().unwrap_or_default().to_string_lossy();
    let racine = nom_simple(&origine);
    // En une fois, car un autre PC peut ajouter une image du même nom.
    let nom = base.en_une_fois(|| {
        let mut essai = 1;
        loop {
            let nom = match essai {
                1 => format!("{racine}.{extension}"),
                n => format!("{racine}-{n}.{extension}"),
            };
            match base.meme_image(dossier, &nom, &contenu)? {
                None => {
                    base.ecrire_image(dossier, &nom, &contenu)?;
                    return Ok(nom);
                }
                // La même image peut servir plusieurs fois.
                Some(true) => return Ok(nom),
                Some(false) => essai += 1,
            }
        }
    })?;
    Ok(format!("![{}]({nom})", description(&origine)))
}

/// Contrôle l'image et renvoie l'extension de son vrai format, car celle du
/// fichier est parfois fausse.
fn verifier(contenu: &[u8], nom: &str) -> Resultat<&'static str> {
    let invalide = || Erreur::ImageInvalide(nom.to_owned());
    let format = image::guess_format(contenu).map_err(|_| invalide())?;
    let extension = match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Gif => "gif",
        ImageFormat::WebP => "webp",
        _ => return Err(invalide()),
    };
    let lecteur = ImageReader::with_format(Cursor::new(contenu), format);
    let (largeur, hauteur) = lecteur.into_dimensions().map_err(|_| invalide())?;
    if largeur.max(hauteur) > COTE_MAX {
        return Err(Erreur::ImageTropGrande {
            nom: nom.to_owned(),
            largeur,
            hauteur,
            max: COTE_MAX,
        });
    }
    Ok(extension)
}

/// Nom de fichier sans espace ni signe particulier, qui auraient un sens en
/// Markdown ou dans une adresse.
fn nom_simple(nom: &str) -> String {
    let nom: String = nom.replace("%20", " ").nfc().collect();
    let mots: Vec<&str> = nom
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|mot| !mot.is_empty())
        .collect();
    let simple: String = mots.join("-").chars().take(LONGUEUR_MAX_NOM).collect();
    if simple.is_empty() { "image".to_owned() } else { simple }
}

/// Le nom d'origine, sans les signes qui fermeraient la description.
fn description(nom: &str) -> String {
    nettoyer(&nom.replace("%20", " ").replace(['[', ']', '\\', '`', '<', '>'], " "))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use image::RgbImage;
    use tempfile::TempDir;

    use super::*;

    fn image(dossier: &TempDir, nom: &str, format: ImageFormat, largeur: u32) -> PathBuf {
        let chemin = dossier.path().join(nom);
        RgbImage::new(largeur, 1).save_with_format(&chemin, format).unwrap();
        chemin
    }

    #[test]
    fn copie_sans_rien_remplacer() {
        let (source, wiki) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let base = Base::absente().unwrap();
        let images = wiki.path().join("images");
        let chat = image(&source, "Mon chat (été).PNG", ImageFormat::Png, 2);
        let attendu = "![Mon chat (été)](Mon-chat-été.png)";
        assert_eq!(ajouter(&base, &images, &chat).unwrap(), attendu);
        assert_eq!(fs::read(images.join("Mon-chat-été.png")).unwrap(), fs::read(&chat).unwrap());
        // La même image n'est pas copiée deux fois.
        assert_eq!(ajouter(&base, &images, &chat).unwrap(), attendu);
        assert_eq!(fs::read_dir(&images).unwrap().count(), 1);

        let autre = image(&source, "Mon chat (été).PNG", ImageFormat::Png, 3);
        assert_eq!(
            ajouter(&base, &images, &autre).unwrap(),
            "![Mon chat (été)](Mon-chat-été-2.png)"
        );
        assert_eq!(fs::read_dir(&images).unwrap().count(), 2);
    }

    #[test]
    fn fichiers_refuses_ou_corriges() {
        let (source, wiki) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let base = Base::absente().unwrap();
        let faux = source.path().join("faux.png");
        fs::write(&faux, "du texte").unwrap();
        assert!(
            matches!(ajouter(&base, wiki.path(), &faux), Err(Erreur::ImageInvalide(nom)) if nom == "faux.png")
        );
        let grande = image(&source, "grande.png", ImageFormat::Png, COTE_MAX + 1);
        assert!(matches!(
            ajouter(&base, wiki.path(), &grande),
            Err(Erreur::ImageTropGrande { .. })
        ));
        assert_eq!(fs::read_dir(wiki.path()).unwrap().count(), 0);

        let photo = image(&source, "photo.png", ImageFormat::Jpeg, 2);
        assert_eq!(ajouter(&base, wiki.path(), &photo).unwrap(), "![photo](photo.jpg)");
    }

    #[test]
    fn noms() {
        assert_eq!(nom_simple("IMG_2026.12%20a#b"), "IMG_2026-12-a-b");
        assert_eq!(nom_simple("(…)"), "image");
        assert_eq!(description("a [b]  c"), "a b c");
    }
}
