use anyhow::Result;
use clap::Parser;
use store_port_wizard::{run_wizard, WizardCli};

fn main() -> Result<()> {
    let cli = WizardCli::parse();
    let summary = run_wizard(cli)?;

    println!(
        "Perfil firmado generado en: {}",
        summary.exported.profile_path.display()
    );
    println!(
        "Tienda: {} ({}) | Rol: {:?} | Impresora: {}",
        summary.exported.signed_profile.payload.store_name,
        summary.exported.signed_profile.payload.store_code,
        summary.exported.signed_profile.payload.store_role,
        summary
            .exported
            .signed_profile
            .payload
            .printer_config
            .printer_name_or_port
    );
    if let Some(fdb) = summary.discovery.database_path.as_ref() {
        println!("Base de datos legada detectada: {}", fdb.display());
    }
    if let Some(cred) = summary.exported.credentials_path.as_ref() {
        println!("Credenciales Bearer guardadas en: {}", cred.display());
    }
    println!(
        "Firma Ed25519 verificada (clave pública: {})",
        summary.exported.public_key_hex
    );

    Ok(())
}
