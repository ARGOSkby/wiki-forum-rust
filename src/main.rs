// Pas de console derrière la fenêtre dans la version finale.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apparence;
mod application;
mod base;
mod calendrier;
mod connexion;
mod couleurs;
mod emplacement;
mod images;
mod markdown;
mod mise_a_jour;
mod outils;
mod texte;

use std::error::Error;

use eframe::egui;

const NOM: &str = "Wiki";

fn main() {
    if let Err(erreur) = lancer() {
        signaler(&erreur.to_string());
        std::process::exit(1);
    }
}

fn lancer() -> Result<(), Box<dyn Error>> {
    // Rien n'est écrit ailleurs, et aucun droit d'administrateur n'est demandé.
    let reglages = std::env::home_dir()
        .ok_or("Impossible de trouver le dossier de l'utilisateur.")?
        .join(emplacement::NOM_DOSSIER);
    let executable = std::env::current_exe()?;
    mise_a_jour::nettoyer(&executable);
    let ancien = executable.with_file_name("donnees");
    let emplacement = emplacement::Emplacement::lire(reglages, ancien)?;

    let icone = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icone.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(NOM)
            .with_app_id("wiki-forum")
            .with_icon(icone)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 480.0]),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        NOM,
        options,
        Box::new(|cc| {
            apparence::installer(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(application::Application::new(emplacement, executable, &cc.egui_ctx)?))
        }),
    )
    .map_err(|e| format!("Impossible d'ouvrir la fenêtre :\n\n{e}").into())
}

#[cfg(windows)]
fn signaler(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let large = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (message, titre) = (large(message), large(NOM));
    // SAFETY : les deux chaînes finissent par un zéro et vivent pendant l'appel.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), message.as_ptr(), titre.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn signaler(message: &str) {
    eprintln!("{message}");
}
