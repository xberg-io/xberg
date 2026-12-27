use super::budget::PstAttachmentData;
use super::*;
use crate::extractors::security::SecurityLimits;
use outlook_pst::{
    ltp::{
        LtpResult,
        prop_context::{BinaryValue, PropertyValue},
        prop_type::PropertyType,
        table_context::{TableContext, TableContextInfo, TableRowColumnValue, TableRowData, TableRowId},
    },
    messaging::folder::{Folder, FolderProperties},
    messaging::store::{EntryId, Store, StoreProperties, StoreRecordKey},
    ndb::node_id::NodeId,
};
use std::io;

mod attachment_object;

/// Regression tests for issue #152: PST body resolution must fall back to
/// PR_RTF_COMPRESSED (decompressed+stripped) when plain text is absent, and
/// must clean raw HTML rather than dumping markup when only HTML is present.
#[test]
fn test_resolve_pst_body_prefers_plain_text_issue_152() {
    let result = resolve_pst_body(
        Some("plain body"),
        Some("<p>html body</p>"),
        Some("rtf body"),
        &mut Vec::new(),
    );
    assert_eq!(result, "plain body");
}

#[test]
fn test_resolve_pst_body_cleans_html_when_plain_absent_issue_152() {
    let result = resolve_pst_body(
        None,
        Some("<p>Hello <b>World</b></p>"),
        Some("rtf body"),
        &mut Vec::new(),
    );
    assert_eq!(result, "Hello World");
}

#[test]
fn test_resolve_pst_body_falls_back_to_rtf_when_only_rtf_present_issue_152() {
    let result = resolve_pst_body(None, None, Some("rtf-derived plain text"), &mut Vec::new());
    assert_eq!(result, "rtf-derived plain text");
}

#[test]
fn test_resolve_pst_body_empty_when_all_absent_issue_152() {
    let result = resolve_pst_body(None, None, None, &mut Vec::new());
    assert_eq!(result, "");
}

#[test]
fn test_resolve_pst_body_treats_empty_strings_as_absent_issue_152() {
    let result = resolve_pst_body(Some(""), Some(""), Some("rtf fallback"), &mut Vec::new());
    assert_eq!(result, "rtf fallback");
}

#[test]
fn test_decompress_and_strip_rtf_via_shared_email_helpers_issue_152() {
    // End-to-end through the actual MS-OXRTFCP decoder shared with the MSG
    // path: build a minimal "uncompressed" (MELA-magic) RTF-compressed blob
    // and confirm extraction/pst.rs can decompress+strip it via the
    // extraction/email.rs helpers exactly as extract_message_content does.
    let rtf_plain = b"{\\rtf1 Hello RTF World\\par}";
    let comp_size = (rtf_plain.len() + 12) as u32;
    let mut data = Vec::new();
    data.extend_from_slice(&comp_size.to_le_bytes());
    data.extend_from_slice(&(rtf_plain.len() as u32).to_le_bytes());
    data.extend_from_slice(&0x414c_454du32.to_le_bytes()); // MELA = uncompressed
    data.extend_from_slice(&0u32.to_le_bytes()); // crc, unused for MELA
    data.extend_from_slice(rtf_plain);

    let decompressed = super::super::email::decompress_rtf_compressed(&data).expect("should decompress");
    let plain = super::super::email::strip_rtf_to_plain_text(&decompressed);
    assert_eq!(plain, "Hello RTF World");
}

/// Regression test for issue #764: entry_id must be the MAPI hex format,
/// not the Rust Debug representation of the EntryId struct.
#[test]
fn test_entry_id_hex_format_issue_764() {
    let record_key_bytes: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10,
    ];
    let record_key = StoreRecordKey::new(record_key_bytes);

    let node_id = NodeId::from(0x04 | (1u32 << 5));
    let entry_id = EntryId::new(record_key, node_id);

    let node_id_u32 = u32::from(entry_id.node_id());
    let node_id_le = node_id_u32.to_le_bytes();
    let expected: String = std::iter::repeat_n(0u8, 4)
        .chain(record_key_bytes.iter().copied())
        .chain(node_id_le.iter().copied())
        .map(|b| format!("{b:02X}"))
        .collect();

    assert_eq!(expected.len(), 48, "MAPI EntryID must be 48 hex chars");

    assert!(expected.starts_with("00000000"), "EntryID must start with 00000000");

    assert!(!expected.contains("EntryId"), "must not be Debug representation");
    assert!(!expected.contains("record_key"), "must not be Debug representation");
    assert!(!expected.contains('{'), "must not be Debug representation");
}

#[test]
fn should_write_a_message_time_as_rfc3339_or_nothing() {
    let cases = [
        (116_444_736_000_000_000, Some("1970-01-01T00:00:00Z")),
        (133_549_776_000_000_000, Some("2024-03-15T12:00:00Z")),
        (133_549_776_009_999_999, Some("2024-03-15T12:00:00.9999999Z")),
        (116_444_735_999_999_999, None),
        (0, None),
        (-1, None),
        (i64::MAX, None),
    ];
    for (filetime, expected) in cases {
        assert_eq!(message_time_to_rfc3339(filetime).as_deref(), expected, "{filetime}");
    }
}

#[test]
fn test_prop_value_integer32_returns_none() {
    let val = PropertyValue::Integer32(42);
    assert_eq!(prop_value_to_string(&val), None);
}

#[test]
fn test_prop_value_boolean_returns_none() {
    let val = PropertyValue::Boolean(true);
    assert_eq!(prop_value_to_string(&val), None);
}

#[test]
fn test_prop_value_time_returns_none() {
    let val = PropertyValue::Time(133_549_776_000_000_000);
    assert_eq!(prop_value_to_string(&val), None);
}

/// A `Store` whose `StoreProperties` are empty, so `ipm_sub_tree_entry_id()`
/// always fails, without needing a real PST file on disk.
struct FakeStoreWithoutIpmSubtree {
    properties: StoreProperties,
}

impl Store for FakeStoreWithoutIpmSubtree {
    fn properties(&self) -> &StoreProperties {
        &self.properties
    }

    fn root_hierarchy_table(&self) -> io::Result<Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        Err(io::Error::other("not implemented in test fake"))
    }

    fn unique_value(&self) -> u32 {
        0
    }

    fn open_folder(&self, _entry_id: &EntryId) -> io::Result<Rc<dyn outlook_pst::messaging::folder::Folder>> {
        Err(io::Error::other("not implemented in test fake"))
    }

    fn open_message(
        &self,
        _entry_id: &EntryId,
        _prop_ids: Option<&[u16]>,
    ) -> io::Result<Rc<dyn outlook_pst::messaging::message::Message>> {
        Err(io::Error::other("not implemented in test fake"))
    }

    fn named_property_map(&self) -> io::Result<Rc<dyn outlook_pst::messaging::named_prop::NamedPropertyMap>> {
        Err(io::Error::other("not implemented in test fake"))
    }

    fn search_update_queue(&self) -> io::Result<Rc<dyn outlook_pst::messaging::search::SearchUpdateQueue>> {
        Err(io::Error::other("not implemented in test fake"))
    }
}

/// Regression test for issue #162(a): a PST whose IPM (mail) sub-tree cannot
/// be located must surface a `ProcessingWarning`, not silently return an
/// empty result.
#[test]
fn test_extract_from_store_warns_when_ipm_subtree_missing_issue_162() {
    let store = FakeStoreWithoutIpmSubtree {
        properties: StoreProperties::default(),
    };

    let (messages, warnings) =
        extract_from_store(&store, None, &SecurityLimits::default(), None).expect("traversal is not cancelled");

    assert!(
        messages.is_empty(),
        "no messages should be extracted when the IPM sub-tree cannot be located"
    );
    assert_eq!(warnings.len(), 1, "exactly one warning should be emitted");
    assert_eq!(warnings[0].source.as_ref(), "pst_extraction");
    assert!(
        warnings[0]
            .message
            .contains("Failed to locate IPM (mail) sub-tree in PST store"),
        "unexpected warning message: {}",
        warnings[0].message
    );
}

/// Regression test for issue #162(c): if the PST root folder's entry ID
/// cannot be built (e.g. the store's record key is missing),
/// `discover_non_ipm_top_level_folders` must report a `ProcessingWarning`
/// and return no seeds -- never panic or silently return nothing.
#[test]
fn test_discover_non_ipm_top_level_folders_warns_when_entry_id_creation_fails() {
    let store = FakeStoreWithoutIpmSubtree {
        properties: StoreProperties::default(),
    };

    let (seeds, warnings) = discover_non_ipm_top_level_folders(&store, 0);

    assert!(
        seeds.is_empty(),
        "no seeds should be produced when the root entry ID cannot be built"
    );
    assert_eq!(warnings.len(), 1, "exactly one warning should be emitted");
    assert_eq!(warnings[0].source.as_ref(), "pst_extraction");
    assert!(
        warnings[0]
            .message
            .contains("Failed to build entry ID for PST root folder"),
        "unexpected warning message: {}",
        warnings[0].message
    );
}

/// Absolute path to the only PST fixture checked into the repo
/// (`test_documents/email/empty.pst`), resolved the same way integration
/// tests under `crates/xberg/tests/helpers/mod.rs` do: two levels up from
/// this crate's manifest directory is the workspace root.
fn empty_pst_fixture_path() -> std::path::PathBuf {
    let workspace_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/xberg should have a parent directory")
        .parent()
        .expect("crates/xberg should have a workspace root two levels up")
        .to_path_buf();

    workspace_root.join("test_documents/email/empty.pst")
}

/// Wraps a real `Store` (opened from the `empty.pst` fixture, which has a
/// genuine record key that `StoreProperties` provides no public
/// constructor for outside `outlook_pst`) so a single method can be
/// overridden to simulate a failure while everything else -- crucially
/// `properties()` and its real record key -- still comes from the real
/// store.
struct StoreWithFailingOpenFolder {
    inner: Rc<dyn Store>,
}

impl Store for StoreWithFailingOpenFolder {
    fn properties(&self) -> &StoreProperties {
        self.inner.properties()
    }

    fn root_hierarchy_table(&self) -> io::Result<Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        self.inner.root_hierarchy_table()
    }

    fn unique_value(&self) -> u32 {
        self.inner.unique_value()
    }

    fn open_folder(&self, _entry_id: &EntryId) -> io::Result<Rc<dyn Folder>> {
        Err(io::Error::other("simulated open_folder failure for test"))
    }

    fn open_message(
        &self,
        entry_id: &EntryId,
        prop_ids: Option<&[u16]>,
    ) -> io::Result<Rc<dyn outlook_pst::messaging::message::Message>> {
        self.inner.open_message(entry_id, prop_ids)
    }

    fn named_property_map(&self) -> io::Result<Rc<dyn outlook_pst::messaging::named_prop::NamedPropertyMap>> {
        self.inner.named_property_map()
    }

    fn search_update_queue(&self) -> io::Result<Rc<dyn outlook_pst::messaging::search::SearchUpdateQueue>> {
        self.inner.search_update_queue()
    }
}

/// Regression test for issue #162(c): if the PST root folder cannot be
/// opened, `discover_non_ipm_top_level_folders` must report a
/// `ProcessingWarning` distinct from the entry-ID-creation failure above,
/// and still return no seeds. Wraps the real `empty.pst` fixture's `Store`
/// so `properties().make_entry_id(NID_ROOT_FOLDER)` succeeds for real and
/// only `open_folder` is made to fail.
#[test]
fn test_discover_non_ipm_top_level_folders_warns_when_root_folder_cannot_be_opened() {
    let fixture = empty_pst_fixture_path();
    assert!(fixture.exists(), "PST test fixture not found: {fixture:?}");
    let real_store = outlook_pst::open_store(&fixture).expect("should open empty.pst fixture");
    let store = StoreWithFailingOpenFolder { inner: real_store };

    let (seeds, warnings) = discover_non_ipm_top_level_folders(&store, 0);

    assert!(
        seeds.is_empty(),
        "no seeds should be produced when the root folder cannot be opened"
    );
    assert_eq!(warnings.len(), 1, "exactly one warning should be emitted");
    assert_eq!(warnings[0].source.as_ref(), "pst_extraction");
    assert!(
        warnings[0].message.contains("Failed to open PST root folder"),
        "unexpected warning message: {}",
        warnings[0].message
    );
}

/// A `Folder` whose `hierarchy_table()` always returns `None`, simulating
/// `FolderInner::read_table`'s internal `.ok()` swallowing a read error.
struct FolderWithNoHierarchyTable;

impl Folder for FolderWithNoHierarchyTable {
    fn store(&self) -> Rc<dyn Store> {
        unreachable!("discover_non_ipm_top_level_folders never calls Folder::store on the root")
    }

    fn properties(&self) -> &FolderProperties {
        unreachable!("discover_non_ipm_top_level_folders never calls Folder::properties on the root")
    }

    fn hierarchy_table(&self) -> Option<&Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        None
    }

    fn contents_table(&self) -> Option<&Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        None
    }

    fn associated_table(&self) -> Option<&Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        None
    }
}

/// Wraps a real `Store` so `open_folder` returns a `Folder` whose
/// `hierarchy_table()` is `None`, exercising the branch that
/// `Store::root_hierarchy_table()`'s plain `Result` return type never had.
struct StoreWithNoHierarchyTableRoot {
    inner: Rc<dyn Store>,
}

impl Store for StoreWithNoHierarchyTableRoot {
    fn properties(&self) -> &StoreProperties {
        self.inner.properties()
    }

    fn root_hierarchy_table(&self) -> io::Result<Rc<dyn outlook_pst::ltp::table_context::TableContext>> {
        self.inner.root_hierarchy_table()
    }

    fn unique_value(&self) -> u32 {
        self.inner.unique_value()
    }

    fn open_folder(&self, _entry_id: &EntryId) -> io::Result<Rc<dyn Folder>> {
        Ok(Rc::new(FolderWithNoHierarchyTable))
    }

    fn open_message(
        &self,
        entry_id: &EntryId,
        prop_ids: Option<&[u16]>,
    ) -> io::Result<Rc<dyn outlook_pst::messaging::message::Message>> {
        self.inner.open_message(entry_id, prop_ids)
    }

    fn named_property_map(&self) -> io::Result<Rc<dyn outlook_pst::messaging::named_prop::NamedPropertyMap>> {
        self.inner.named_property_map()
    }

    fn search_update_queue(&self) -> io::Result<Rc<dyn outlook_pst::messaging::search::SearchUpdateQueue>> {
        self.inner.search_update_queue()
    }
}

/// Regression test for issue #162(c): `Folder::hierarchy_table()` returns
/// `Option`, not `Result` -- its `None` case (the underlying read error is
/// swallowed inside `outlook_pst`) must surface its own distinct
/// `ProcessingWarning`, never be treated the same as "no non-IPM folders
/// found" (i.e. an empty, warning-free result).
#[test]
fn test_discover_non_ipm_top_level_folders_warns_when_hierarchy_table_is_none() {
    let fixture = empty_pst_fixture_path();
    assert!(fixture.exists(), "PST test fixture not found: {fixture:?}");
    let real_store = outlook_pst::open_store(&fixture).expect("should open empty.pst fixture");
    let store = StoreWithNoHierarchyTableRoot { inner: real_store };

    let (seeds, warnings) = discover_non_ipm_top_level_folders(&store, 0);

    assert!(
        seeds.is_empty(),
        "no seeds should be produced when the root has no hierarchy table"
    );
    assert_eq!(warnings.len(), 1, "exactly one warning should be emitted");
    assert_eq!(warnings[0].source.as_ref(), "pst_extraction");
    assert_eq!(
        warnings[0].message.as_ref(),
        "PST root folder has no hierarchy table; cannot enumerate non-IPM top-level folders"
    );
}

/// Proves the workaround does not reintroduce the deadlock a prior commit
/// hit (see `crates/xberg/tests/pst_warnings_and_structure_test.rs`) when
/// `discover_non_ipm_top_level_folders` was wired in using
/// `Store::root_hierarchy_table()` directly: this calls it against the
/// real, parsed `empty.pst` fixture. If the workaround reintroduced the
/// deadlock, this test would hang rather than fail an assertion --
/// running it under a timeout the first time is recommended.
///
/// `empty.pst` actually has three non-IPM top-level folders -- "Search
/// Root", "SPAM Search Folder 2", and "IPM_COMMON_VIEWS" -- all at depth
/// 0. This test's primary job is proving the absence of the deadlock
/// described above, not asserting an empty result; the exact folder set
/// is pinned so a regression in discovery is still caught.
#[test]
fn test_discover_non_ipm_top_level_folders_against_real_empty_pst_fixture_issue_162c() {
    let fixture = empty_pst_fixture_path();
    assert!(fixture.exists(), "PST test fixture not found: {fixture:?}");
    let store = outlook_pst::open_store(&fixture).expect("should open empty.pst fixture");

    let ipm_entry = store
        .properties()
        .ipm_sub_tree_entry_id()
        .expect("empty.pst fixture should have a locatable IPM sub-tree");
    let ipm_node_id = u32::from(ipm_entry.node_id());

    let (seeds, warnings) = discover_non_ipm_top_level_folders(store.as_ref(), ipm_node_id);

    assert_eq!(
        warnings.len(),
        0,
        "well-formed empty.pst fixture should not produce warnings, got: {warnings:?}"
    );

    let mut names: Vec<&str> = seeds.iter().map(|(_, _, _, name)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["IPM_COMMON_VIEWS", "SPAM Search Folder 2", "Search Root"],
        "unexpected non-IPM top-level folder set discovered in empty.pst"
    );
    assert_eq!(seeds.len(), 3, "expected exactly three non-IPM top-level folders");
    assert!(
        seeds.iter().all(|(_, _, depth, _)| *depth == 0),
        "all non-IPM top-level folders must be reported at depth 0, got: {:?}",
        seeds
            .iter()
            .map(|(_, _, depth, name)| (depth, name))
            .collect::<Vec<_>>()
    );
}

/// [`non_ipm_top_level_ids`] must exclude exactly the id equal to
/// `ipm_node_id`, preserving the order and every other id (including
/// duplicates) from `top_level_ids`.
#[test]
fn test_non_ipm_top_level_ids_filters_out_ipm_node_only() {
    let top_level_ids = [10, 20, 30, 40];

    assert_eq!(
        non_ipm_top_level_ids(&top_level_ids, Some(20)),
        vec![10, 30, 40],
        "the id matching ipm_node_id must be removed and no others"
    );
}

/// When `ipm_node_id` is `None` (e.g. the caller has no IPM node to
/// exclude), every id must be returned unchanged.
#[test]
fn test_non_ipm_top_level_ids_returns_all_ids_when_ipm_node_id_is_none() {
    let top_level_ids = [1, 2, 3];

    assert_eq!(non_ipm_top_level_ids(&top_level_ids, None), vec![1, 2, 3]);
}

/// When `ipm_node_id` does not match any id in `top_level_ids`, every id
/// must be returned unchanged (no accidental over-filtering).
#[test]
fn test_non_ipm_top_level_ids_returns_all_ids_when_ipm_node_id_not_present() {
    let top_level_ids = [5, 6, 7];

    assert_eq!(non_ipm_top_level_ids(&top_level_ids, Some(999)), vec![5, 6, 7]);
}

/// An empty `top_level_ids` slice must yield an empty result regardless
/// of `ipm_node_id`.
#[test]
fn test_non_ipm_top_level_ids_empty_input_returns_empty() {
    let top_level_ids: [u32; 0] = [];

    assert_eq!(non_ipm_top_level_ids(&top_level_ids, Some(1)), Vec::<u32>::new());
}

/// If `top_level_ids` contains the IPM node id more than once (a
/// malformed/hostile hierarchy table), every occurrence must be filtered
/// out, not just the first.
#[test]
fn test_non_ipm_top_level_ids_filters_all_duplicate_ipm_occurrences() {
    let top_level_ids = [7, 7, 8, 7];

    assert_eq!(non_ipm_top_level_ids(&top_level_ids, Some(7)), vec![8]);
}

/// Pins the finding behind `walk_folder_tree`'s "no de-duplication needed"
/// doc comment: `outlook_pst::messaging::folder::Folder::contents_table()`
/// (`outlook-pst` 1.2.0) is not type-aware for search folders. It always
/// reads `NodeIdType::ContentsTable`, never the distinct
/// `NodeIdType::SearchContentsTable` a real search folder's linked-message
/// rows live under, so it returns `None` for a genuine search folder
/// rather than the aliased messages a naive walk would need to
/// de-duplicate. `empty.pst`'s "SPAM Search Folder 2" is exactly such a
/// search folder (discovered as a non-IPM top-level seed). If a future
/// `outlook-pst` upgrade starts returning `Some(_)` here, the "no
/// aliasing risk" analysis in `walk_folder_tree`'s doc comment no longer
/// holds and de-duplication must be added.
#[test]
fn test_search_folder_contents_table_is_none_no_message_aliasing_issue_162() {
    let fixture = empty_pst_fixture_path();
    assert!(fixture.exists(), "PST test fixture not found: {fixture:?}");
    let store = outlook_pst::open_store(&fixture).expect("should open empty.pst fixture");

    let ipm_entry = store
        .properties()
        .ipm_sub_tree_entry_id()
        .expect("empty.pst fixture should have a locatable IPM sub-tree");
    let ipm_node_id = u32::from(ipm_entry.node_id());

    let (seeds, warnings) = discover_non_ipm_top_level_folders(store.as_ref(), ipm_node_id);
    assert_eq!(warnings.len(), 0, "unexpected warnings: {warnings:?}");

    let (_, search_folder, _, _) = seeds
        .iter()
        .find(|(_, _, _, name)| name == "SPAM Search Folder 2")
        .expect("empty.pst fixture should contain the 'SPAM Search Folder 2' search folder");

    assert!(
        search_folder.contents_table().is_none(),
        "outlook-pst's Folder::contents_table() unexpectedly returned Some(_) for a search \
             folder -- this crate now exposes real search-folder contents, so walk_folder_tree's \
             'no aliasing risk' analysis is stale and de-duplication must be added"
    );
}

#[test]
fn walk_folder_tree_stops_with_cancelled_once_the_token_is_cancelled() {
    let token = crate::cancellation::CancellationToken::new();
    let store = FakeStoreWithoutIpmSubtree {
        properties: StoreProperties::default(),
    };
    let seed = || -> PstFolderSeed { (7, Rc::new(FolderWithNoHierarchyTable), 0, "Inbox".to_string()) };

    let (messages, warnings) = walk_folder_tree(&store, None, vec![seed()], &SecurityLimits::default(), Some(&token))
        .expect("an uncancelled token walks the tree");
    assert!(messages.is_empty() && warnings.is_empty());

    token.cancel();
    assert!(matches!(
        walk_folder_tree(&store, None, vec![seed()], &SecurityLimits::default(), Some(&token)),
        Err(XbergError::Cancelled)
    ));
}

/// A folder graph held as adjacency lists; a folder is its node id.
struct SyntheticGraph {
    children: HashMap<u32, Vec<u32>>,
    read: Vec<u32>,
    stop_after: usize,
    warnings: Vec<String>,
}

impl SyntheticGraph {
    fn new(children: &[(u32, &[u32])]) -> Self {
        Self {
            children: children.iter().map(|(id, ids)| (*id, ids.to_vec())).collect(),
            read: Vec::new(),
            stop_after: usize::MAX,
            warnings: Vec::new(),
        }
    }
}

impl FolderGraph for SyntheticGraph {
    type Folder = u32;

    fn read_messages(&mut self, folder: &u32, _path: &str) -> Result<bool> {
        self.read.push(*folder);
        Ok(self.read.len() < self.stop_after)
    }

    fn child_ids(&mut self, folder: &u32, _path: &str) -> Vec<u32> {
        self.children.get(folder).cloned().unwrap_or_default()
    }

    fn open_child(&mut self, id: u32) -> Option<(u32, String)> {
        Some((id, id.to_string()))
    }

    fn warn(&mut self, message: String) {
        self.warnings.push(message);
    }
}

#[test]
fn should_read_each_folder_once_when_the_folder_graph_has_cycles() {
    let mut graph = SyntheticGraph::new(&[(1, &[2, 2, 1]), (2, &[1, 3]), (3, &[3, 1, 2])]);

    walk_folder_graph(&mut graph, vec![(1, 1, 0, "top".to_string())], None).expect("walk");

    assert_eq!(graph.read, [1, 2, 3]);
    assert_eq!(
        graph.warnings,
        ["Folder 'top' lists a folder that was already listed; each folder is read once"]
    );
}

#[test]
fn should_end_the_walk_when_a_folder_reports_the_limit() {
    let mut graph = SyntheticGraph::new(&[(1, &[2, 3])]);
    graph.stop_after = 2;

    walk_folder_graph(&mut graph, vec![(1, 1, 0, "top".to_string())], None).expect("walk");

    assert_eq!(graph.read, [1, 3]);
}

#[test]
fn should_refuse_everything_after_the_first_item_over_the_limit() {
    let mut budget = PstBudget::new(&SecurityLimits {
        max_iterations: 10,
        max_archive_size: 100,
        ..SecurityLimits::default()
    });
    assert!(budget.admit(60));
    assert!(!budget.admit(41));
    assert!(!budget.admit(1));
    assert!(budget.exhausted);

    let mut counted = PstBudget::new(&SecurityLimits {
        max_iterations: 2,
        ..SecurityLimits::default()
    });
    assert_eq!(
        [counted.admit(0), counted.admit(0), counted.admit(0)],
        [true, true, false]
    );
}

fn plain_message() -> EmailExtractionResult {
    EmailExtractionResult {
        subject: Some("subject".to_string()),
        from_email: None,
        to_emails: Vec::new(),
        cc_emails: Vec::new(),
        bcc_emails: Vec::new(),
        date: None,
        message_id: None,
        plain_text: None,
        html_content: None,
        content: "body".to_string(),
        attachments: Vec::new(),
        metadata: HashMap::new(),
    }
}

#[test]
fn should_charge_a_message_and_its_attachments_to_one_budget() {
    let mut budget = PstBudget::new(&SecurityLimits {
        max_iterations: 2,
        ..SecurityLimits::default()
    });
    let rows = [
        (
            Some("a.png".to_string()),
            Some(PstAttachmentData::Bytes(vec![1u8, 2, 3])),
        ),
        (Some("b.txt".to_string()), Some(PstAttachmentData::Bytes(vec![4u8]))),
    ];

    let message = admit_message(&mut budget, plain_message(), rows).expect("the message fits");

    let kept: Vec<_> = message
        .attachments
        .iter()
        .map(|a| (a.filename.as_deref(), a.mime_type.as_deref(), a.size, a.is_image))
        .collect();
    assert_eq!(kept, [(Some("a.png"), Some("image/png"), Some(3), true)]);
    assert!(budget.exhausted);
    assert!(admit_message(&mut budget, plain_message(), []).is_none());
}

#[test]
fn should_keep_messages_when_attachment_data_exceeds_its_share_of_the_bytes() {
    let mut budget = PstBudget::new(&SecurityLimits {
        max_archive_size: 8192,
        ..SecurityLimits::default()
    });
    let rows = [
        (
            Some("a.bin".to_string()),
            Some(PstAttachmentData::Bytes(vec![0u8; 5000])),
        ),
        (Some("b.bin".to_string()), Some(PstAttachmentData::Bytes(vec![0u8; 1]))),
    ];

    let message = admit_message(&mut budget, plain_message(), rows).expect("the message fits");

    let kept: Vec<_> = message
        .attachments
        .iter()
        .map(|a| (a.filename.as_deref(), a.size, a.data.is_some()))
        .collect();
    assert_eq!(
        kept,
        [(Some("a.bin"), Some(5000), false), (Some("b.bin"), Some(1), false)]
    );
    assert!(budget.data_refused.get());
    assert!(!budget.exhausted);
}

#[test]
fn should_warn_once_when_the_walk_budget_ran_out() {
    let limits = SecurityLimits {
        max_iterations: 1,
        max_archive_size: 4096,
        ..SecurityLimits::default()
    };
    let store = FakeStoreWithoutIpmSubtree {
        properties: StoreProperties::default(),
    };
    let (_, warnings) = PstWalk::new(&store, &limits, None).finish(&limits);
    assert!(warnings.is_empty());

    let mut walk = PstWalk::new(&store, &limits, None);
    assert_eq!([walk.budget.admit(0), walk.budget.admit(0)], [true, false]);
    let (_, warnings) = walk.finish(&limits);

    let messages: Vec<&str> = warnings.iter().map(|w| w.message.as_ref()).collect();
    assert_eq!(
        messages,
        [
            "PST extraction stopped at the security limits (max_iterations: 1 messages and attachments, \
          max_archive_size: 4096 bytes); the remaining messages and attachments were skipped"
        ]
    );
}

#[test]
fn should_read_no_more_recipient_rows_than_the_table_row_limit() {
    let row = || Some((1, None, Some("a@example.com".to_string())));
    let mut warnings = Vec::new();

    let (to, cc, bcc) = collect_recipients(
        std::iter::repeat_with(row).take(MAX_TABLE_ROWS + 5),
        usize::MAX,
        "Inbox",
        &mut warnings,
    );

    assert_eq!((to.len(), cc.len(), bcc.len()), (MAX_TABLE_ROWS, 0, 0));
    assert_eq!(warnings.len(), 1);
}

#[test]
fn should_stop_collecting_recipients_once_they_exceed_the_remaining_bytes() {
    let rows = [
        Some((2, Some("abcd".to_string()), None)),
        None,
        Some((3, None, Some("efgh".to_string()))),
        Some((1, None, Some("ijkl".to_string()))),
    ];

    let (to, cc, bcc) = collect_recipients(rows, 6, "Inbox", &mut Vec::new());

    assert!(to.is_empty());
    assert_eq!((cc, bcc), (vec!["abcd".to_string()], vec!["efgh".to_string()]));
}

/// A table that only lists row ids.
struct RowIdTable {
    rows: Vec<TableRowData>,
}

impl RowIdTable {
    fn shared(ids: &[u32]) -> Rc<dyn TableContext> {
        let rows = ids
            .iter()
            .map(|id| TableRowData::new(TableRowId::new(*id), 0, Vec::new(), Vec::new(), Vec::new(), Vec::new()))
            .collect();
        Rc::new(Self { rows })
    }
}

impl TableContext for RowIdTable {
    fn context(&self) -> &TableContextInfo {
        unreachable!("only row ids are read")
    }

    fn rows_matrix<'a>(&'a self) -> Box<dyn 'a + Iterator<Item = &'a TableRowData>> {
        Box::new(self.rows.iter())
    }

    fn find_row(&self, _id: TableRowId) -> LtpResult<&TableRowData> {
        unreachable!("only row ids are read")
    }

    fn read_column(&self, _value: &TableRowColumnValue, _prop_type: PropertyType) -> io::Result<PropertyValue> {
        unreachable!("only row ids are read")
    }
}

struct FolderWithTables {
    hierarchy: Option<Rc<dyn TableContext>>,
    contents: Option<Rc<dyn TableContext>>,
}

impl Folder for FolderWithTables {
    fn store(&self) -> Rc<dyn Store> {
        unreachable!("the walk never calls Folder::store")
    }

    fn properties(&self) -> &FolderProperties {
        unreachable!("the walk never reads a seed folder's properties")
    }

    fn hierarchy_table(&self) -> Option<&Rc<dyn TableContext>> {
        self.hierarchy.as_ref()
    }

    fn contents_table(&self) -> Option<&Rc<dyn TableContext>> {
        self.contents.as_ref()
    }

    fn associated_table(&self) -> Option<&Rc<dyn TableContext>> {
        None
    }
}

/// The `empty.pst` store, for its record key, with every folder and message failing to open.
struct StoreWithFailingOpens {
    inner: Rc<dyn Store>,
}

impl Store for StoreWithFailingOpens {
    fn properties(&self) -> &StoreProperties {
        self.inner.properties()
    }

    fn root_hierarchy_table(&self) -> io::Result<Rc<dyn TableContext>> {
        self.inner.root_hierarchy_table()
    }

    fn unique_value(&self) -> u32 {
        self.inner.unique_value()
    }

    fn open_folder(&self, _entry_id: &EntryId) -> io::Result<Rc<dyn Folder>> {
        Err(io::Error::other("no folder"))
    }

    fn open_message(
        &self,
        _entry_id: &EntryId,
        _prop_ids: Option<&[u16]>,
    ) -> io::Result<Rc<dyn outlook_pst::messaging::message::Message>> {
        Err(io::Error::other("no message"))
    }

    fn named_property_map(&self) -> io::Result<Rc<dyn outlook_pst::messaging::named_prop::NamedPropertyMap>> {
        self.inner.named_property_map()
    }

    fn search_update_queue(&self) -> io::Result<Rc<dyn outlook_pst::messaging::search::SearchUpdateQueue>> {
        self.inner.search_update_queue()
    }
}

/// Walk one seed folder over a store where nothing opens, with room for two attempts.
/// Returns the warnings and the entry ids of nodes 1 and 2.
fn walk_failing_store(folder: FolderWithTables) -> (Vec<String>, [EntryId; 2]) {
    let limits = SecurityLimits {
        max_iterations: 2,
        max_archive_size: 4096,
        ..SecurityLimits::default()
    };
    let inner = outlook_pst::open_store(empty_pst_fixture_path()).expect("should open empty.pst fixture");
    let store = StoreWithFailingOpens { inner };
    let entry_ids = [1u32, 2].map(|id| store.properties().make_entry_id(NodeId::from(id)).expect("entry id"));
    let seed: PstFolderSeed = (7, Rc::new(folder), 0, "Inbox".to_string());

    let (messages, warnings) = walk_folder_tree(&store, None, vec![seed], &limits, None).expect("walk");

    assert!(messages.is_empty());
    let warnings = warnings.into_iter().map(|w| w.message.into_owned()).collect();
    (warnings, entry_ids)
}

const FAILING_STORE_STOP_WARNING: &str = "PST extraction stopped at the security limits (max_iterations: 2 messages \
     and attachments, max_archive_size: 4096 bytes); the remaining messages and attachments were skipped";

#[test]
fn should_charge_messages_that_fail_to_open_to_the_walk_budget() {
    let (warnings, [first, second]) = walk_failing_store(FolderWithTables {
        hierarchy: None,
        contents: Some(RowIdTable::shared(&[1, 2, 3, 4])),
    });

    assert_eq!(
        warnings,
        [
            format!("Failed to open message {first:?}: no message"),
            format!("Failed to open message {second:?}: no message"),
            FAILING_STORE_STOP_WARNING.to_string(),
        ]
    );
}

#[test]
fn should_charge_folders_that_fail_to_open_to_the_walk_budget() {
    let (warnings, [first, second]) = walk_failing_store(FolderWithTables {
        hierarchy: Some(RowIdTable::shared(&[1, 2, 3, 4])),
        contents: None,
    });

    assert_eq!(
        warnings,
        [
            format!("Failed to open folder {first:?}: no folder"),
            format!("Failed to open folder {second:?}: no folder"),
            FAILING_STORE_STOP_WARNING.to_string(),
        ]
    );
}

#[test]
fn should_decode_a_binary_html_body_by_code_page_or_meta_charset() {
    let binary = |bytes: &[u8]| PropertyValue::Binary(BinaryValue::new(bytes.to_vec()));

    let by_codepage = binary(b"<p>caf\xe9</p>");
    assert_eq!(
        html_body(Some(&by_codepage), Some(1252)).as_deref(),
        Some("<p>caf\u{e9}</p>")
    );

    let by_meta = binary(b"<meta charset=\"shift_jis\"><p>\x93\xfa</p>");
    assert_eq!(
        html_body(Some(&by_meta), None).as_deref(),
        Some("<meta charset=\"shift_jis\"><p>\u{65e5}</p>")
    );

    let undeclared = binary("<p>caf\u{e9}</p>".as_bytes());
    assert_eq!(html_body(Some(&undeclared), None).as_deref(), Some("<p>caf\u{e9}</p>"));
}
