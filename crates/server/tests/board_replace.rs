use musns_server::api::replace_last_board_section;

#[test]
fn replaces_last_section_and_keeps_older_history() {
    let existing = "# adder\n\n## 1 — Old One\n\nfirst\n\n## 2 — Old Two\n\nsecond\n";
    let out = replace_last_board_section(existing, "adder", 3, "New", "x");
    assert!(out.contains("New"), "missing new: {out}");
    assert!(!out.contains("Old Two"), "old two not replaced: {out}");
    assert!(out.contains("Old One"), "older history missing: {out}");
}
