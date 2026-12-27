use anyhow::Result;
use clap::Parser;
use store_port_wizard::{run_hardware_only, run_wizard, WizardCli};

fn main() -> Result<()> {
    let cli = WizardCli::parse();
    if cli.hardware_only {
        let summary = run_hardware_only(cli)?;
        println!(
            "Perfil de hardware (sin firma) generado en: {}",
            summary.profile_path.display()
        );
        println!(
            "Impresora de tickets: {} ({:?}, {} col)",
            summary.profile.printer_config.printer_name_or_port,
            summary.profile.printer_config.paper_width,
            summary.test_config.receipt_config.columns()
        );
        if let Some(label) = summary.profile.label_printer.as_ref() {
            println!(
                "Impresora EPL2: {} (x={}, y={}, densidad={}, rotación={})",
                label.label_printer_name,
                label.x_offset_dots,
                label.y_offset_dots,
                label.darkness,
                label.rotation
            );
        }
        return Ok(());
    }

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
