use std::fs;
use std::process::Command;

use pos_core::domain::inventory::StoreRole;
use pos_core::escpos::{EscPosEncoding, PaperWidth};
use pos_core::profile::SignedStoreProfile;
use store_port_wizard::profile_export::load_and_verify_profile;
use store_port_wizard::{run_wizard, CliStoreRole, WizardCli};
use tempfile::TempDir;
use uuid::Uuid;

#[test]
fn end_to_end_wizard_with_fixture_dir_mock_and_non_interactive() {
    let fixture_dir = TempDir::new().unwrap();
    fs::write(
        fixture_dir.path().join("registry.json"),
        r#"{
  "HKCU\\Software\\eleventa": {
    "NombreTienda": "Boutique Mariposa",
    "Impresora": "EPSON TM-T20III",
    "AnchoPapel": 58,
    "IncluirPrecioUnitario": true,
    "DescripcionCompleta": false
  }
}"#,
    )
    .unwrap();
    fs::write(
        fixture_dir.path().join("ticket.cfg"),
        "Encabezado = Boutique Mariposa|Av. Reforma 123\nPie = ¡Vuelva pronto!\nCajon = 1B 70 00 20 C8\n",
    )
    .unwrap();
    fs::write(fixture_dir.path().join("PDVDATA.FDB"), b"FDB-FIXTURE").unwrap();

    let out_dir = TempDir::new().unwrap();
    let out_file = out_dir.path().join("store-profile.json");

    let summary = run_wizard(WizardCli {
        mock: true,
        non_interactive: true,
        fixture_dir: Some(fixture_dir.path().to_path_buf()),
        out: Some(out_file.clone()),
        store_name: None,
        store_code: Some("sat-mariposa".to_string()),
        store_role: Some(CliStoreRole::Satellite),
        master_url: Some("https://master.tailnet.ts.net:8443".to_string()),
        bearer_token: Some("tok-mariposa-999".to_string()),
        printer: None,
        label_printer: Some("Zebra EPL2".into()),
        paper_width: None,
        columns_override: None,
        encoding: Some(store_port_wizard::CliEncoding::Cp850),
        scanner_mode: None,
        serial_port: None,
        mock_barcode: Some("7500001122334".to_string()),
        local_only: false,
        hardware_only: false,
        store_id: None,
    })
    .unwrap();

    assert!(out_file.exists());
    assert_eq!(summary.exported.signed_profile.payload.printer_config.label_printer_name.as_deref(), Some("Zebra EPL2"));
    assert!(summary.test_report.test_print_sent);
    assert!(summary.test_report.drawer_kick_sent);
    assert!(summary.test_report.drawer_confirmed);
    assert_eq!(
        summary.test_report.scanned_barcode.as_deref(),
        Some("7500001122334")
    );
    assert_eq!(
        summary.discovery.database_path.as_deref(),
        Some(fixture_dir.path().join("PDVDATA.FDB").as_path())
    );

    let verified: SignedStoreProfile = load_and_verify_profile(&out_file).unwrap();
    assert_eq!(verified.payload.store_name, "Boutique Mariposa");
    assert_eq!(verified.payload.store_code, "sat-mariposa");
    assert_eq!(verified.payload.store_role, StoreRole::Satellite);
    assert_eq!(
        verified.payload.printer_config.paper_width,
        PaperWidth::Mm58
    );
    assert_eq!(
        verified.payload.printer_config.encoding,
        EscPosEncoding::Cp850
    );
    assert!(verified.payload.printer_config.include_unit_price);
    assert!(!verified.payload.printer_config.full_description);
    assert_eq!(verified.payload.printer_config.drawer_kick.t1_pulse, 0x20);
    assert_eq!(verified.payload.printer_config.drawer_kick.t2_pulse, 0xC8);
}

#[test]
fn cli_binary_runs_with_mock_and_non_interactive_flags() {
    let out_dir = TempDir::new().unwrap();
    let out_file = out_dir.path().join("store-profile.json");

    let exe = env!("CARGO_BIN_EXE_store-port-wizard");
    let output = Command::new(exe)
        .args([
            "--mock",
            "--non-interactive",
            "--out",
            out_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out_file.exists());
    let verified = load_and_verify_profile(&out_file).unwrap();
    assert_eq!(verified.payload.store_name, "Boutique Moda Centro");
}

#[test]
fn local_only_mock_non_interactive_exports_master_profile_without_credentials_sidecar() {
    let out_dir = TempDir::new().unwrap();
    let out_file = out_dir.path().join("store-profile.json");
    let explicit_store_id = Uuid::new_v4();

    let summary = run_wizard(WizardCli {
        mock: true,
        non_interactive: true,
        fixture_dir: None,
        out: Some(out_file.clone()),
        store_name: Some("Matriz Local".to_string()),
        store_code: Some("master".to_string()),
        store_role: None,
        master_url: Some("https://ignored.example.com".to_string()),
        bearer_token: Some("ignored-secret".to_string()),
        printer: None,
        label_printer: None,
        paper_width: None,
        columns_override: None,
        encoding: None,
        scanner_mode: None,
        serial_port: None,
        mock_barcode: None,
        local_only: true,
        hardware_only: false,
        store_id: Some(explicit_store_id),
    })
    .unwrap();

    assert!(out_file.exists());
    assert!(summary.exported.credentials_path.is_none());
    assert!(!out_dir.path().join("store-credentials.json").exists());

    let verified = load_and_verify_profile(&out_file).unwrap();
    assert_eq!(verified.payload.store_id, explicit_store_id);
    assert_eq!(verified.payload.store_role, StoreRole::Master);
    assert_eq!(verified.payload.master_api_url, "");

    // Also exercise the CLI binary flags `--local-only --store-id`.
    let cli_out_dir = TempDir::new().unwrap();
    let cli_out_file = cli_out_dir.path().join("store-profile.json");
    let cli_store_id = Uuid::new_v4();
    let exe = env!("CARGO_BIN_EXE_store-port-wizard");
    let output = Command::new(exe)
        .args([
            "--mock",
            "--non-interactive",
            "--local-only",
            "--store-id",
            &cli_store_id.to_string(),
            "--out",
            cli_out_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!cli_out_dir.path().join("store-credentials.json").exists());
    let cli_verified = load_and_verify_profile(&cli_out_file).unwrap();
    assert_eq!(cli_verified.payload.store_id, cli_store_id);
    assert_eq!(cli_verified.payload.store_role, StoreRole::Master);
    assert_eq!(cli_verified.payload.master_api_url, "");
}
