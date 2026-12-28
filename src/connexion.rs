//! Choix de la base, gardé dans `donnees/connexion.json`.

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::base::{Erreur, Resultat, echange::ecrire, en_ligne::Reglages};

const FICHIER: &str = "connexion.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Choix {
    /// Utiliser la base en ligne plutôt que celle de ce PC.
    pub en_ligne: bool,
    /// Gardés même quand la base de ce PC est utilisée, pour y revenir.
    pub reglages: Reglages,
    /// Chiffré par Windows : seule la même session Windows peut le relire.
    mot_de_passe: Option<String>,
}

impl Choix {
    /// Utiliser cette base en ligne, en retenant le mot de passe s'il est donné.
    pub fn en_ligne(reglages: Reglages, mot_de_passe: Option<&str>) -> Self {
        let mot_de_passe =
            mot_de_passe.and_then(|m| coffre::fermer(m.as_bytes())).map(|c| en_hexa(&c));
        Self { en_ligne: true, reglages, mot_de_passe }
    }

    pub fn lire(donnees: &Path) -> Resultat<Self> {
        let chemin = donnees.join(FICHIER);
        let texte = match fs::read_to_string(&chemin) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            texte => texte,
        };
        texte
            .and_then(|texte| Ok(serde_json::from_str(&texte)?))
            .map_err(|e| Erreur::Fichier(chemin, e))
    }

    pub fn ecrire(&self, donnees: &Path) -> Resultat<()> {
        let chemin = donnees.join(FICHIER);
        let texte = serde_json::to_string_pretty(self)
            .map_err(|e| Erreur::Fichier(chemin.clone(), e.into()))?;
        ecrire(&chemin, texte.as_bytes())
    }

    /// `None` s'il n'a pas été retenu, ou s'il l'a été sur un autre PC.
    pub fn mot_de_passe(&self) -> Option<String> {
        let chiffre = depuis_hexa(self.mot_de_passe.as_ref()?)?;
        String::from_utf8(coffre::ouvrir(&chiffre)?).ok()
    }
}

fn en_hexa(octets: &[u8]) -> String {
    octets.iter().map(|octet| format!("{octet:02x}")).collect()
}

fn depuis_hexa(texte: &str) -> Option<Vec<u8>> {
    let chiffres: Option<Vec<u8>> =
        texte.chars().map(|c| c.to_digit(16).map(|chiffre| chiffre as u8)).collect();
    Some(chiffres?.chunks(2).map(|paire| paire.iter().fold(0, |n, c| n << 4 | c)).collect())
}

/// Chiffrement propre à la session Windows de l'utilisateur.
#[cfg(windows)]
mod coffre {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    fn donnees(octets: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: octets.len() as u32, pbData: octets.as_ptr().cast_mut() }
    }

    /// Copie le résultat alloué par Windows, puis le libère.
    ///
    /// # Safety
    /// `sortie` doit avoir été remplie par une des deux fonctions de Windows.
    unsafe fn recuperer(sortie: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe {
            let copie = match sortie.cbData {
                0 => Vec::new(),
                taille => std::slice::from_raw_parts(sortie.pbData, taille as usize).to_vec(),
            };
            LocalFree(sortie.pbData.cast());
            copie
        }
    }

    pub fn fermer(clair: &[u8]) -> Option<Vec<u8>> {
        let mut sortie = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        // SAFETY : Windows ne modifie pas l'entrée, qui vit pendant l'appel.
        unsafe {
            let reussi = CryptProtectData(
                &donnees(clair),
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut sortie,
            );
            (reussi != 0).then(|| recuperer(sortie))
        }
    }

    pub fn ouvrir(chiffre: &[u8]) -> Option<Vec<u8>> {
        let mut sortie = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        // SAFETY : comme ci-dessus.
        unsafe {
            let reussi = CryptUnprotectData(
                &donnees(chiffre),
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut sortie,
            );
            (reussi != 0).then(|| recuperer(sortie))
        }
    }
}

/// Linux ne sert qu'au développement : le mot de passe n'y est pas retenu.
#[cfg(not(windows))]
mod coffre {
    pub fn fermer(_: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn ouvrir(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choix_garde_sans_mot_de_passe_en_clair() {
        let dossier = tempfile::tempdir().unwrap();
        assert_eq!(Choix::lire(dossier.path()).unwrap(), Choix::default());

        let reglages = Reglages { serveur: "sql.exemple.fr".into(), ..Default::default() };
        let choix = Choix::en_ligne(reglages, Some("sésame"));
        choix.ecrire(dossier.path()).unwrap();
        let relu = Choix::lire(dossier.path()).unwrap();
        assert_eq!(relu, choix);
        assert_eq!(relu.mot_de_passe(), cfg!(windows).then(|| "sésame".to_owned()));
        let texte = fs::read_to_string(dossier.path().join(FICHIER)).unwrap();
        assert!(!texte.contains("sésame"));

        fs::write(dossier.path().join(FICHIER), "{").unwrap();
        assert!(matches!(Choix::lire(dossier.path()), Err(Erreur::Fichier(..))));
    }

    #[test]
    fn hexa() {
        assert_eq!(depuis_hexa(&en_hexa(&[0, 15, 255])), Some(vec![0, 15, 255]));
        assert_eq!(depuis_hexa("0g"), None);
    }
}
