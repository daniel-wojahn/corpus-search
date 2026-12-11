use corpus_search::ocr::{Workspace, parse_workspace, publish_result};

#[test]
fn uses_verified_workspace_identity_for_confirmation() -> anyhow::Result<()> {
    let output = "Token: unused-test-token\nWorkspace: research-group (ac-mock1)\nUser: scholar";
    assert_eq!(
        parse_workspace(output)?,
        Workspace {
            name: "research-group".into(),
            id: "ac-mock1".into(),
        }
    );
    assert!(parse_workspace("Workspace: Unknown (authentication failure)").is_err());
    assert!(parse_workspace("Workspace: Unknown (ws-example)").is_err());
    Ok(())
}

#[test]
fn publishes_a_complete_sidecar_without_overwriting_existing_text() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pdf = dir.path().join("Book.pdf");
    std::fs::write(&pdf, b"temporary fixture")?;
    let output = pdf.with_extension("txt");

    assert!(publish_result(&pdf, "---Page 1---\nབོད་ཡིག\n", 2).is_err());
    assert!(publish_result(&pdf, "---Page 1---\nབོད་ཡིག\n---Page x---\n", 1).is_err());
    assert!(!output.exists());
    let complete = "---Page 1---\nབོད་ཡིག\n---Page 2---\n\n";
    let existing = pdf.with_extension("TXT");
    std::fs::write(&existing, "existing companion")?;
    assert!(publish_result(&pdf, complete, 2).is_err());
    std::fs::remove_file(existing)?;
    assert_eq!(publish_result(&pdf, complete, 2)?, output);
    assert!(publish_result(&pdf, "---Page 1---\nother\n", 1).is_err());
    assert_eq!(std::fs::read_to_string(output)?, complete);
    Ok(())
}
