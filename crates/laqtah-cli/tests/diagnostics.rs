//! Doctor must stay noninteractive and never export arbitrary configuration/log contents.
#[test]
fn doctor_saves_allowlisted_json_without_starting_a_controller() {
    let root = std::env::temp_dir().join(laqtah_media::library::new_clip_id());
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("capture-restore-token"), "PRIVATE_PORTAL_TOKEN").unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[capture]\ntarget_id = \"PRIVATE_TARGET\"\naudio_source_ids = [\"PRIVATE_DEVICE\"]\n",
    )
    .unwrap();
    let report = root.join("report.json");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_laqtah"))
        .args(["doctor", "--report"])
        .arg(&report)
        .env("LAQTAH_RUNTIME_DIR", root.join("runtime"))
        .env("LAQTAH_CONFIG_DIR", &config)
        .env("LAQTAH_TEST_MODE", "1")
        .output()
        .unwrap();
    // A missing system dependency may make doctor exit 1, but it must still write a report.
    assert!(report.exists(), "{}", String::from_utf8_lossy(&output.stderr));
    let json = std::fs::read_to_string(&report).unwrap();
    assert!(!json.contains("PRIVATE_"));
    assert!(!json.contains(&root.to_string_lossy().to_string()));
    assert!(!root.join("runtime/controller.sock").exists());
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["contract_version"], laqtah_contract::CONTRACT_VERSION);
    assert!(value["checks"].is_array());
    std::fs::remove_dir_all(root).unwrap();
}
