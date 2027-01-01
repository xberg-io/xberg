//! Extract and reconcile native ruled, tagged, and heuristic tables.

use super::{
    NativeHierarchySegments, NativeTableMetadata, TableExtractionResult, cut_short_by_time_limit,
    table_stage_failure_warning,
};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::pdf::native::{NativeDocument, hierarchy::ArtifactRetention};

fn probe_table_origin(kind: &str, table: &crate::types::Table) {
    if std::env::var_os("XBERG_PROOF_5997_NATIVE_TABLES").is_none() {
        return;
    }
    use sha2::{Digest, Sha256};

    if let Ok(grid) = serde_json::to_vec(&table.cells) {
        let hash = hex::encode(Sha256::digest(grid));
        eprintln!("proof5997 native_table origin={kind} sha={hash}");
    }
}

pub(super) fn extract_native_tables(
    doc: &mut NativeDocument,
    config: &ExtractionConfig,
    allow_single_column: bool,
    artifacts: ArtifactRetention,
    retain_hierarchy_segments: bool,
    tables_cut: &mut bool,
) -> TableExtractionResult {
    crate::pdf::native::guard_native_panic(
        || -> Result<TableExtractionResult> {
            let cancel = config.runtime.cancel_token.as_ref();
            let mut page_paths = crate::pdf::native::table::TablePagePaths::default();
            let ruled = crate::pdf::native::table::extract_ruled_tables(doc, &mut page_paths, config)
                .unwrap_or_else(|error| {
                    // A cancelled run fails as a whole at the check after the image pass. ~keep
                    tracing::warn!(target: super::NATIVE_TABLE_TRACE_TARGET, "xberg_native_pdf ruled table extraction failed: {error}");
                    crate::pdf::native::table::RuledTableExtraction {
                        tables: Vec::new(),
                        tagged: Vec::new(),
                        warnings: vec![
                            table_stage_failure_warning("native", &error),
                            table_stage_failure_warning("bordered", &error),
                        ],
                        recovered_only: Default::default(),
                    }
                });
            let covered_pages = ruled.covered_pages();
            let hierarchy_segments = crate::pdf::native::table::extract_tables_heuristic(
                doc,
                allow_single_column,
                &covered_pages,
                artifacts,
                &mut page_paths,
                cancel,
            );
            // Read before the segment read below, so only a table loop can have left a page unread. ~keep
            *tables_cut = cut_short_by_time_limit(config);
            let hierarchy_segments = hierarchy_segments.map(|mut extraction| {
                let keep: Vec<bool> = extraction
                    .tables
                    .iter()
                    .map(|table| ruled.allows_heuristic_table(table))
                    .collect();
                if keep.iter().any(|keep| !keep) {
                    let mut mask = keep.iter();
                    extraction.tables.retain(|_| *mask.next().unwrap_or(&true));
                    let mut mask = keep.iter();
                    extraction.grids.retain(|_| *mask.next().unwrap_or(&true));
                    let mut mask = keep.iter();
                    extraction.completed.retain(|_| *mask.next().unwrap_or(&true));
                    let mut mask = keep.iter();
                    extraction.scripts.retain(|_| *mask.next().unwrap_or(&true));
                }
                extraction
            });
            let mut warnings = ruled.warnings;
            let (mut combined, mut native_grids): (Vec<_>, Vec<_>) = ruled
                .tables
                .into_iter()
                .map(|entry| {
                    probe_table_origin("ruled", &entry.table);
                    (
                        entry.table,
                        NativeTableMetadata {
                            ruled: true,
                            complete_table: false,
                            grid: entry.grid,
                            scripts: entry.scripts,
                            complete_leading_header: entry.complete_leading_header,
                            source_members: entry.source_members,
                            closed_box: entry.closed_box,
                        },
                    )
                })
                .unzip();
            // A tagged table is declared by the producer, not drawn: it follows the ruled
            // tables, keeps `ruled` false, and is complete, so no heuristic fragment is
            // stitched onto it. ~keep
            for entry in ruled.tagged {
                probe_table_origin("tagged", &entry.table);
                combined.push(entry.table);
                native_grids.push(NativeTableMetadata {
                    ruled: false,
                    complete_table: true,
                    grid: entry.grid,
                    scripts: entry.scripts,
                    complete_leading_header: entry.complete_leading_header,
                    source_members: entry.source_members,
                    closed_box: entry.closed_box,
                });
            }
            let hierarchy_segments = match hierarchy_segments {
                Ok(extraction) => {
                    let table_count = extraction.tables.len();
                    let mut completed = extraction.completed.into_iter();
                    let mut heuristic_metadata: Vec<NativeTableMetadata> = (0..table_count)
                        .map(|_| NativeTableMetadata {
                            complete_table: completed.next().unwrap_or(false),
                            ..NativeTableMetadata::default()
                        })
                        .collect();
                    for (metadata, grid) in heuristic_metadata.iter_mut().zip(extraction.grids) {
                        metadata.grid = grid;
                    }
                    for (metadata, scripts) in heuristic_metadata.iter_mut().zip(extraction.scripts) {
                        metadata.scripts = scripts;
                    }
                    for table in &extraction.tables {
                        probe_table_origin("heuristic", table);
                    }
                    combined.extend(extraction.tables);
                    native_grids.extend(heuristic_metadata);
                    drop((
                        extraction.hierarchy_segments.pages,
                        extraction.hierarchy_segments.used_structure_tree,
                    ));
                    if retain_hierarchy_segments && !cut_short_by_time_limit(config) {
                        let (pages, used_structure_tree) =
                            crate::pdf::native::hierarchy::script_evidence::extract_all_segment_carriers(
                                doc, artifacts, cancel,
                            )
                            .map_err(|error| match error {
                                crate::pdf::error::PdfError::Cancelled => crate::XbergError::Cancelled,
                                error => {
                                    crate::XbergError::parsing(format!("PDF hierarchy extraction failed: {error}"))
                                }
                            })?;
                        Some(NativeHierarchySegments {
                            pages,
                            used_structure_tree,
                        })
                    } else {
                        None
                    }
                }
                Err(error) => {
                    tracing::warn!(target: super::NATIVE_TABLE_TRACE_TARGET, "xberg_native_pdf heuristic table extraction failed, skipping tables: {error}");
                    warnings.push(table_stage_failure_warning("heuristic", &error));
                    None
                }
            };
            let keep: Vec<bool> = combined
                .iter()
                .enumerate()
                .map(|(index, table)| {
                    let metadata = native_grids.get(index);
                    let exempt = metadata.is_some_and(|metadata| metadata.ruled || metadata.grid.is_some());
                    let page_height = table.bounding_box.and_then(|_| {
                        doc.doc
                            .get_page_media_box((table.page_number.saturating_sub(1)) as usize)
                            .ok()
                            .map(|(_, bottom, _, top)| top - bottom)
                    });
                    exempt || !crate::pdf::table_normalize::is_page_letterhead_table(table, page_height)
                })
                .collect();
            if keep.iter().any(|keep| !keep) {
                let mut mask = keep.iter();
                combined.retain(|_| *mask.next().unwrap_or(&true));
                let mut mask = keep.iter();
                native_grids.retain(|_| *mask.next().unwrap_or(&true));
            }
            let repaired_tables = combined
                .iter_mut()
                .map(crate::pdf::table_normalize::repair_consistently_merged_numeric_column)
                .filter(|repaired| *repaired)
                .count();
            if repaired_tables > 0 {
                tracing::debug!(target: super::NATIVE_TABLE_TRACE_TARGET, repaired_tables, "repaired collapsed PDF table columns");
            }
            for table in &combined {
                probe_table_origin("retained", table);
            }
            Ok((combined, native_grids, hierarchy_segments, warnings))
        },
        |panic| crate::error::XbergError::Parsing {
            message: format!("xberg_native_pdf panicked during table extraction: {panic}"),
            source: None,
        },
    )
    .unwrap_or_else(|e| {
        tracing::warn!(target: super::NATIVE_TABLE_TRACE_TARGET, "xberg_native_pdf table extraction panicked, skipping tables: {e}");
        (
            Vec::new(),
            Vec::new(),
            None,
            vec![table_stage_failure_warning("whole-document", &e)],
        )
    })
}
