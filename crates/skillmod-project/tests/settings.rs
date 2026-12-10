//! `settings.toml`: first-use detection, persistence, and changes.

mod support;

use std::fs;

use skillmod_project::ProjectError;
use skillmod_project::agents::{AgentId, agent_table};
use skillmod_project::settings::{SETTINGS_VERSION, Settings, SettingsOrigin};
use support::Tmp;

fn ids(settings: &Settings) -> Vec<&str> {
    settings.agents.iter().map(AgentId::as_str).collect()
}

fn agent_ids(ids: &[&str]) -> Vec<AgentId> {
    ids.iter().map(|i| AgentId::new(*i)).collect()
}

#[test]
fn detect_enables_agents_whose_config_dirs_exist() {
    let home = Tmp::new();
    home.mkdir(".codex");
    home.mkdir(".claude");
    fs::write(home.join(".cursor"), "a file, not a directory").unwrap();
    let settings = Settings::detect(&home.path, agent_table());
    assert_eq!(settings.version, SETTINGS_VERSION);
    assert_eq!(ids(&settings), ["claude", "codex"], "table order");
}

#[test]
fn first_use_persists_detection_and_never_changes_silently() {
    let home = Tmp::new();
    let config = Tmp::new();
    let path = config.join("nested/settings.toml");
    home.mkdir(".gemini");

    let (settings, origin) = Settings::load_or_init(&path, &home.path, agent_table()).unwrap();
    assert_eq!(origin, SettingsOrigin::Initialized);
    assert_eq!(ids(&settings), ["gemini"]);
    assert!(path.is_file());

    // A newly installed agent does not change the persisted selection.
    home.mkdir(".claude");
    let (again, origin) = Settings::load_or_init(&path, &home.path, agent_table()).unwrap();
    assert_eq!(origin, SettingsOrigin::Loaded);
    assert_eq!(again, settings);
}

#[test]
fn first_use_with_no_agents_persists_an_empty_list() {
    let home = Tmp::new();
    let config = Tmp::new();
    let path = config.join("settings.toml");
    let (settings, origin) = Settings::load_or_init(&path, &home.path, agent_table()).unwrap();
    assert_eq!(origin, SettingsOrigin::Initialized);
    assert!(settings.agents.is_empty());
    assert_eq!(Settings::load(&path).unwrap(), Some(settings));
}

#[test]
fn save_and_load_round_trip() {
    let config = Tmp::new();
    let path = config.join("settings.toml");
    assert_eq!(Settings::load(&path).unwrap(), None);
    let settings = Settings {
        version: SETTINGS_VERSION,
        agents: agent_ids(&["claude", "cursor"]),
    };
    settings.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("version = 1"), "{text}");
    assert!(text.contains(r#"agents = ["claude", "cursor"]"#), "{text}");
    assert_eq!(Settings::load(&path).unwrap(), Some(settings));
}

#[test]
fn load_normalizes_order_and_duplicates() {
    let config = Tmp::new();
    let path = config.join("settings.toml");
    fs::write(
        &path,
        "version = 1\nagents = [\"cursor\", \"claude\", \"cursor\"]\n",
    )
    .unwrap();
    assert_eq!(
        ids(&Settings::load(&path).unwrap().unwrap()),
        ["claude", "cursor"]
    );
}

#[test]
fn load_rejects_malformed_files() {
    let config = Tmp::new();
    let path = config.join("settings.toml");
    for text in [
        "version = 1\nagents = [\"nope\"]\n",
        "version = 2\nagents = []\n",
        "agents = []\n",
        "version = 1\n",
        "version = 1\nagents = \"claude\"\n",
        "not toml",
    ] {
        fs::write(&path, text).unwrap();
        match Settings::load(&path) {
            Err(ProjectError::Settings { path: p, .. }) => assert_eq!(p, path),
            other => panic!("{text:?}: {other:?}"),
        }
    }
}

#[test]
fn with_changes_applies_enable_then_disable_in_table_order() {
    let settings = Settings {
        version: SETTINGS_VERSION,
        agents: agent_ids(&["codex"]),
    };
    let changed = settings
        .with_changes(&agent_ids(&["cursor", "claude"]), &agent_ids(&["codex"]))
        .unwrap();
    assert_eq!(ids(&changed), ["claude", "cursor"]);
    let both = settings
        .with_changes(&agent_ids(&["claude"]), &agent_ids(&["claude"]))
        .unwrap();
    assert_eq!(ids(&both), ["codex"]);
    assert!(matches!(
        settings.with_changes(&agent_ids(&["nope"]), &[]),
        Err(ProjectError::UnknownAgent { .. })
    ));
    assert!(matches!(
        settings.with_changes(&[], &agent_ids(&["nope"])),
        Err(ProjectError::UnknownAgent { .. })
    ));
}
