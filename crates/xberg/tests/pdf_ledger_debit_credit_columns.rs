//! A borderless wallet statement read as a ledger table: `Narration | Debit | Credit | Balance`
//! with no ruling between rows, a date line over each day's transactions and a diagonal watermark.
//!
//! The descriptions are capitalised runs whose words each became a cell token and split across
//! columns, the watermark's words landed in the amount cells, and most pages were refused as too
//! empty, so the statement came out as one paragraph per day with no way to tell a debit from a
//! credit. The ground truth names the column of every transaction, verified by the running balance.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_file_path, skip_if_missing};
use xberg::types::Table;
use xberg::{ExtractionConfig, OutputFormat};

const STATEMENT: &str = "pdf/evalmatch/nigeria_ember_wallet_statement_17pg.pdf";
const TRANSACTIONS: &str = "ground_truth/structured/evalmatch/nigeria_ember_wallet_statement_17pg.transactions.json";
const PAGES: usize = 17;
/// Every this-many transactions is checked, so the sample spans every page of the statement.
const SAMPLE_STRIDE: usize = 15;

struct Transaction {
    narration: String,
    amount: String,
    balance: String,
    column: String,
}

fn transactions() -> Vec<Transaction> {
    let text = std::fs::read_to_string(get_test_file_path(TRANSACTIONS)).expect("read the transaction ground truth");
    let json: serde_json::Value = serde_json::from_str(&text).expect("parse the transaction ground truth");
    json["transactions"]
        .as_array()
        .expect("a transactions array")
        .iter()
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().expect("a string field").to_string();
            Transaction {
                narration: field("narration"),
                amount: field("amount"),
                balance: field("balance"),
                column: field("column"),
            }
        })
        .collect()
}

fn trimmed(row: &[String]) -> Vec<&str> {
    row.iter().map(|cell| cell.trim()).collect()
}

fn describe(tables: &[std::sync::Arc<Table>]) -> String {
    tables
        .iter()
        .map(|table| format!("page {}:\n{}", table.page_number, xberg::table_to_markdown(table)))
        .collect::<Vec<_>>()
        .join("\n---\n")
}

#[test]
fn ledger_amounts_sit_under_their_debit_or_credit_header() {
    if skip_if_missing(STATEMENT) || skip_if_missing(TRANSACTIONS) {
        return;
    }
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_uri_document_blocking(get_test_file_path(STATEMENT), Some("application/pdf"), &config)
        .expect("extract the statement");
    assert!(
        !document
            .content
            .lines()
            .any(|line| line.starts_with('#') && line.contains("NOT A REAL BANK STATEMENT")),
        "the diagonal watermark became a heading:\n{}",
        document.content
    );
    let tables = &document.tables;
    assert!(
        (PAGES..=2 * PAGES).contains(&tables.len()),
        "expected one ledger table per page, got {}:\n{}",
        tables.len(),
        describe(tables)
    );

    let transactions = transactions();
    assert_eq!(transactions.len(), 629, "the ground truth lists every transaction");
    let mut pages = std::collections::BTreeSet::new();
    for transaction in transactions.iter().step_by(SAMPLE_STRIDE) {
        let found = tables.iter().find_map(|table| {
            let row = table.cells.iter().map(|row| trimmed(row)).find(|row| {
                row.contains(&transaction.amount.as_str()) && row.contains(&transaction.balance.as_str())
            })?;
            Some((table, row))
        });
        let Some((table, row)) = found else {
            panic!(
                "no table row holds {} beside balance {}:\n{}",
                transaction.amount,
                transaction.balance,
                describe(tables)
            );
        };
        let header = trimmed(&table.cells[0]);
        assert_eq!(
            header,
            ["Narration", "Debit", "Credit", "Balance"],
            "page {} table header:\n{}",
            table.page_number,
            xberg::table_to_markdown(table)
        );
        let column = header
            .iter()
            .position(|label| *label == transaction.column)
            .expect("the header names the transaction's column");
        assert_eq!(
            row,
            {
                let mut expected = vec![row[0], "", "", transaction.balance.as_str()];
                expected[column] = transaction.amount.as_str();
                expected
            },
            "{} ({}) belongs under {} on page {}",
            transaction.narration,
            transaction.amount,
            transaction.column,
            table.page_number
        );
        assert!(
            row[0].contains(transaction.narration.as_str()),
            "row {row:?} does not carry the narration {:?}",
            transaction.narration
        );
        pages.insert(table.page_number);
    }
    assert_eq!(pages.len(), PAGES, "the sample covers only pages {pages:?}");
}
