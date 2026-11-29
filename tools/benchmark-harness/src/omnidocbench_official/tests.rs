use super::*;

fn sample() -> String {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("omnidocbench_official/testdata/omnidocbench-official.sample.json");
    std::fs::read_to_string(path).expect("the sample report the Python import test produces")
}

#[test]
fn reads_the_report_the_python_adapter_writes() {
    let report = parse_official_report(&sample()).unwrap();
    assert_eq!(report.evaluator_revision, "baf13e5a009cb3bc7400ab7891b6a05d7fd330b7");
    let framework = &report.frameworks["xberg/md"];
    assert_eq!(framework.omnidocbench_official_text_edit, Some(0.25));
    assert_eq!(framework.omnidocbench_official_formula_edit, None);
    assert_eq!(framework.omnidocbench_official_table_teds, Some(0.75));
    assert_eq!(framework.per_page["omnidoc_doc_a"].table_teds, vec![1.0, 0.5]);
    assert_eq!(framework.per_page["omnidoc_doc_b"].formula_edit, None);
}

#[test]
fn rejects_unknown_fields_versions_and_inconsistent_counts() {
    let mut value: serde_json::Value = serde_json::from_str(&sample()).unwrap();
    value["frameworks"]["xberg/md"]["extra"] = serde_json::json!(1);
    assert!(parse_official_report(&value.to_string()).is_err());

    let mut value: serde_json::Value = serde_json::from_str(&sample()).unwrap();
    value["schema_version"] = serde_json::json!(2);
    assert!(parse_official_report(&value.to_string()).is_err());

    let mut value: serde_json::Value = serde_json::from_str(&sample()).unwrap();
    value["frameworks"]["xberg/md"]["pages"] = serde_json::json!(3);
    assert!(parse_official_report(&value.to_string()).is_err());

    let mut value: serde_json::Value = serde_json::from_str(&sample()).unwrap();
    value["frameworks"]["xberg/md"]["omnidocbench_official_text_edit"] = serde_json::json!(1.5);
    assert!(parse_official_report(&value.to_string()).is_err());
}
