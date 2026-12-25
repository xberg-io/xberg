//! Tests for file loading functionality.

use crate::core::ServerConfig;
use std::fs;
use tempfile::tempdir;

#[test]
fn test_from_toml_file() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.toml");

    fs::write(
        &config_path,
        r#"
host = "0.0.0.0"
port = 3000
cors_origins = ["https://example.com", "https://other.com"]
max_request_body_bytes = 50000000
max_multipart_field_bytes = 75000000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_toml_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
    assert_eq!(config.cors_origins.len(), 2);
    assert_eq!(config.max_request_body_bytes, 50_000_000);
    assert_eq!(config.max_multipart_field_bytes, 75_000_000);
}

#[test]
fn test_from_yaml_file() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.yaml");

    fs::write(
        &config_path,
        r#"
host: 0.0.0.0
port: 3000
cors_origins:
  - https://example.com
  - https://other.com
max_request_body_bytes: 50000000
max_multipart_field_bytes: 75000000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_yaml_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
    assert_eq!(config.cors_origins.len(), 2);
    assert_eq!(config.max_request_body_bytes, 50_000_000);
    assert_eq!(config.max_multipart_field_bytes, 75_000_000);
}

#[test]
fn test_from_json_file() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.json");

    fs::write(
        &config_path,
        r#"{
  "host": "0.0.0.0",
  "port": 3000,
  "cors_origins": ["https://example.com", "https://other.com"],
  "max_request_body_bytes": 50000000,
  "max_multipart_field_bytes": 75000000
}
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_json_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
    assert_eq!(config.cors_origins.len(), 2);
    assert_eq!(config.max_request_body_bytes, 50_000_000);
    assert_eq!(config.max_multipart_field_bytes, 75_000_000);
}

#[test]
fn test_from_file_auto_detects_toml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.toml");

    fs::write(
        &config_path,
        r#"
host = "0.0.0.0"
port = 3000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
}

#[test]
fn test_from_file_auto_detects_yaml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.yaml");

    fs::write(
        &config_path,
        r#"
host: 0.0.0.0
port: 3000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
}

#[test]
fn test_from_file_auto_detects_json() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.json");

    fs::write(&config_path, r#"{"host": "0.0.0.0", "port": 3000}"#).unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
}

#[test]
fn test_from_file_unsupported_extension() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.txt");

    fs::write(&config_path, "host = 0.0.0.0").unwrap();

    let result = ServerConfig::from_file(&config_path);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Unsupported config file format")
    );
}

#[test]
fn test_from_file_no_extension() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server");

    fs::write(&config_path, "host = 0.0.0.0").unwrap();

    let result = ServerConfig::from_file(&config_path);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("no extension found"));
}

#[test]
fn test_cors_origins_empty_in_toml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.toml");

    fs::write(
        &config_path,
        r#"
host = "127.0.0.1"
port = 8000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_toml_file(&config_path).unwrap();
    assert!(config.cors_origins.is_empty());
    assert!(!config.cors_allows_all());
}

#[test]
fn test_full_configuration_toml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.toml");

    fs::write(
        &config_path,
        r#"
host = "192.168.1.100"
port = 9000
cors_origins = ["https://app1.com", "https://app2.com", "https://app3.com"]
max_request_body_bytes = 200000000
max_multipart_field_bytes = 150000000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_toml_file(&config_path).unwrap();
    assert_eq!(config.host, "192.168.1.100");
    assert_eq!(config.port, 9000);
    assert_eq!(config.listen_addr(), "192.168.1.100:9000");
    assert_eq!(config.cors_origins.len(), 3);
    assert!(!config.cors_allows_all());
    assert!(config.is_origin_allowed("https://app1.com"));
    assert!(!config.is_origin_allowed("https://app4.com"));
    assert_eq!(config.max_request_body_bytes, 200_000_000);
    assert_eq!(config.max_multipart_field_bytes, 150_000_000);
    assert_eq!(config.max_request_body_mb(), 191);
    assert_eq!(config.max_multipart_field_mb(), 144);
}

#[test]
fn test_from_file_with_nested_server_section_toml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("xberg.toml");

    fs::write(
        &config_path,
        r#"
[server]
host = "0.0.0.0"
port = 3000
cors_origins = ["https://example.com"]

[ocr]
backend = "tesseract"
language = "eng"

[extraction]
enabled = true
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 3000);
    assert_eq!(config.cors_origins.len(), 1);
    assert_eq!(config.cors_origins[0], "https://example.com");
}

#[test]
fn test_from_file_with_nested_server_section_yaml() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("xberg.yaml");

    fs::write(
        &config_path,
        r#"
server:
  host: 0.0.0.0
  port: 4000
  cors_origins:
    - https://example.com

ocr:
  backend: tesseract
  language: eng
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 4000);
    assert_eq!(config.cors_origins.len(), 1);
}

#[test]
fn test_from_file_with_nested_server_section_json() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("xberg.json");

    fs::write(
        &config_path,
        r#"
{
  "server": {
    "host": "0.0.0.0",
    "port": 5000,
    "cors_origins": ["https://example.com"]
  },
  "ocr": {
    "backend": "tesseract",
    "language": "eng"
  }
}
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 5000);
    assert_eq!(config.cors_origins.len(), 1);
}

#[test]
fn test_from_file_flat_format_still_works() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("server.toml");

    fs::write(
        &config_path,
        r#"
host = "192.168.1.1"
port = 6000
        "#,
    )
    .unwrap();

    let config = ServerConfig::from_file(&config_path).unwrap();
    assert_eq!(config.host, "192.168.1.1");
    assert_eq!(config.port, 6000);
}

fn load_error(name: &str, content: &str) -> String {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join(name);
    fs::write(&config_path, content).unwrap();
    ServerConfig::from_file(&config_path).unwrap_err().to_string()
}

#[test]
fn should_name_the_key_when_a_server_section_value_has_the_wrong_type() {
    for (name, content) in [
        ("xberg.toml", "[server]\nport = \"9000\"\n"),
        ("xberg.yaml", "server:\n  port: \"9000\"\n"),
        ("xberg.json", r#"{"server": {"port": "9000"}}"#),
    ] {
        let error = load_error(name, content);
        assert!(
            error.ends_with("key `port`: invalid type: string \"9000\", expected u16"),
            "{error}"
        );
    }
}

#[test]
fn should_name_the_key_when_a_server_section_key_is_unknown() {
    for (name, content) in [
        ("xberg.toml", "[server]\nprot = 1\n"),
        ("xberg.yaml", "server:\n  prot: 1\n"),
        ("xberg.json", r#"{"server": {"prot": 1}}"#),
    ] {
        let error = load_error(name, content);
        assert!(error.contains("key `prot`: unknown field `prot`"), "{error}");
    }
}

#[test]
fn should_reject_a_server_entry_that_is_not_a_table() {
    for (name, content) in [
        ("xberg.toml", "server = 3\n"),
        ("xberg.yaml", "server: 3\n"),
        ("xberg.json", r#"{"server": 3}"#),
    ] {
        let error = load_error(name, content);
        assert!(error.ends_with("`server` must be a table"), "{error}");
    }
}

#[test]
fn should_return_the_defaults_for_an_extraction_only_file() {
    let dir = tempdir().unwrap();
    for (name, content) in [
        ("xberg.toml", "use_cache = false\n\n[ocr]\nbackend = \"tesseract\"\n"),
        ("xberg.yaml", "use_cache: false\nocr:\n  backend: tesseract\n"),
        ("xberg.json", r#"{"use_cache": false, "ocr": {"backend": "tesseract"}}"#),
        ("empty.yaml", ""),
    ] {
        let config_path = dir.path().join(name);
        fs::write(&config_path, content).unwrap();

        let config = ServerConfig::from_file(&config_path).unwrap();

        assert_eq!(config.listen_addr(), "127.0.0.1:8000", "{name}");
        assert!(config.cors_origins.is_empty(), "{name}");
    }
}

#[test]
fn should_list_every_server_config_field_in_the_flat_file_keys() {
    let serialized = serde_json::to_value(ServerConfig::default()).unwrap();
    let mut fields: Vec<&str> = serialized.as_object().unwrap().keys().map(String::as_str).collect();
    let mut keys = crate::core::server_config::loader::SERVER_KEYS.to_vec();
    fields.sort_unstable();
    keys.sort_unstable();

    assert_eq!(keys, fields);
}

#[test]
fn should_reject_a_repeated_key_and_name_it() {
    let dir = tempdir().unwrap();
    for (name, content, key) in [
        ("nested-port.yaml", "server:\n  port: 3000\n  port: 4000\n", "port"),
        ("flat-port.yaml", "port: 3000\nport: 4000\n", "port"),
        (
            "two-tables.yaml",
            "server:\n  port: 3000\nserver:\n  host: 0.0.0.0\n",
            "server",
        ),
        (
            "nested-port.json",
            r#"{"server": {"port": 3000, "port": 4000}}"#,
            "port",
        ),
        ("flat-port.json", r#"{"port": 3000, "port": 4000}"#, "port"),
        (
            "two-tables.json",
            r#"{"server": {"port": 3000}, "server": {"host": "0.0.0.0"}}"#,
            "server",
        ),
    ] {
        let config_path = dir.path().join(name);
        fs::write(&config_path, content).unwrap();

        let error = ServerConfig::from_file(&config_path).unwrap_err().to_string();

        let expected = format!("duplicate entry with key \"{key}\"");
        assert!(error.contains(&expected), "{name}: {error}");
    }
}
