use corpus_search::{Corpus, Folder, MatchMode, Search};
use std::fs;
use uuid::Uuid;

#[test]
fn ranked_literature_and_both_scripts_share_one_search() -> anyhow::Result<()> {
    let root = std::env::temp_dir().join(format!("corpus-test-{}", Uuid::new_v4()));
    let literature = root.join("literature");
    let primary = root.join("project");
    let wylie = primary.join("wylie");
    fs::create_dir_all(&literature)?;
    fs::create_dir_all(&wylie)?;
    fs::write(literature.join("A.txt"), "bod yig\nbod yig\nbod yig")?;
    fs::write(
        literature.join("B.txt"),
        "bod yig\nBackground and context for the study of Tibetan history.",
    )?;
    write_pdf(&primary.join("History.pdf"), &["", ""])?;
    fs::write(
        primary.join("History.txt"),
        "---Page 2---\nབོད༌\nཡིག་དང་བོད་ཡིག\n",
    )?;
    fs::write(
        wylie.join("Life.txt"),
        "test gzhung / bod yig dang bod yig /",
    )?;

    let search = Search::open(root.join("index"))?;
    let folders = [
        Folder {
            path: literature,
            corpus: Corpus::Literature,
        },
        Folder {
            path: primary,
            corpus: Corpus::Project,
        },
        Folder {
            path: wylie,
            corpus: Corpus::Wylie,
        },
    ];
    let report = search.rebuild(&folders, &Default::default(), |_| {})?;
    assert_eq!(report.indexed, 4);
    let response = search.find("bod yig", MatchMode::Flexible)?;
    assert_eq!(response.literature[0].title, "A.txt");
    assert_eq!(response.literature[0].hits.len(), 3);
    assert!(response.literature[0].score > response.literature[1].score);
    let unicode = search.find("བོད་ཡིག", MatchMode::Flexible)?;
    assert_eq!(unicode.literature[0].title, "A.txt");
    assert_eq!(unicode.literature[0].hits.len(), 3);
    assert_eq!(unicode.project.len(), 2);
    let history = response
        .project
        .iter()
        .find(|doc| doc.title == "History.pdf")
        .unwrap();
    assert_eq!(history.hits.len(), 2);
    assert_eq!(history.hits[0].page, Some(2));
    assert_eq!(history.hits[0].matched, "བོད༌\nཡིག");
    let life = response
        .project
        .iter()
        .find(|doc| doc.title == "Life.txt")
        .unwrap();
    assert_eq!(life.hits.len(), 2);
    assert_eq!(life.hits[0].matched, "bod yig");
    for input in ["bod yig", "བོད་ཡིག"] {
        let exact = search.find(input, MatchMode::Exact)?;
        assert_eq!(exact.literature[0].hits.len(), 3);
        let hit = exact
            .project
            .iter()
            .find(|doc| doc.title == "History.pdf")
            .unwrap();
        assert_eq!(hit.hits.len(), 1);
        assert_eq!(hit.hits[0].matched, "བོད་ཡིག");
    }
    assert_eq!(
        search.find("bod yig", MatchMode::Flexible)?.project.len(),
        2
    );
    assert!(
        search
            .find("study of Tibetan history", MatchMode::Flexible)?
            .project
            .is_empty()
    );

    drop(search);
    let search = Search::open(root.join("index"))?;
    assert_eq!(
        search.find("bod yig", MatchMode::Flexible)?.project.len(),
        2
    );
    drop(search);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn mixed_folder_classifies_each_source_and_honors_file_overrides() -> anyhow::Result<()> {
    use std::collections::BTreeMap;

    let root = std::env::temp_dir().join(format!("corpus-test-{}", Uuid::new_v4()));
    let folder = root.join("mixed");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("Article.txt"),
        "This article discusses the historical transmission of Tibetan texts. བོད་ཡིག",
    )?;
    write_pdf(&folder.join("Biography.pdf"), &["", "", ""])?;
    fs::write(
        folder.join("Biography.txt"),
        "---Page 3---\nབོད་ཡིག་དང་བོད་ཡིག\n",
    )?;
    let wylie = folder.join("Transcription.txt");
    fs::write(&wylie, "bod yig dang bod yig /")?;

    let search = Search::open(root.join("index"))?;
    let folders = [Folder {
        path: folder,
        corpus: Corpus::Mixed,
    }];
    let report = search.rebuild(&folders, &BTreeMap::new(), |_| {})?;
    assert_eq!(
        (report.indexed, report.literature, report.project),
        (3, 2, 1)
    );
    let response = search.find("བོད་ཡིག", MatchMode::Flexible)?;
    assert!(
        response
            .literature
            .iter()
            .any(|doc| doc.title == "Article.txt")
    );
    assert_eq!(response.project[0].title, "Biography.pdf");
    assert_eq!(response.project[0].hits[0].page, Some(3));

    let overrides = BTreeMap::from([(wylie.canonicalize()?, Corpus::Wylie)]);
    let report = search.rebuild(&folders, &overrides, |_| {})?;
    assert_eq!(
        (report.indexed, report.literature, report.project),
        (3, 1, 2)
    );
    let response = search.find("བོད་ཡིག", MatchMode::Flexible)?;
    let transcription = response
        .project
        .iter()
        .find(|doc| doc.title == "Transcription.txt")
        .unwrap();
    assert_eq!(transcription.hits[0].matched, "bod yig");
    assert_eq!(transcription.hits.len(), 2);

    drop(search);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn keeps_embedded_text_and_refuses_stale_page_matches() -> anyhow::Result<()> {
    use corpus_search::StalePage;

    let root = std::env::temp_dir().join(format!("corpus-stale-{}", uuid::Uuid::new_v4()));
    let folder = root.join("literature");
    fs::create_dir_all(&folder)?;
    let article = folder.join("Article.pdf");
    write_pdf(&article, &["first manuscript second manuscript", ""])?;
    fs::write(
        folder.join("Article.TXT"),
        "---Page 1---\nobsolete\n---Page 2---\ncompanion\n---Page 9---\ninvalid\n",
    )?;
    let folders = [Folder {
        path: folder.clone(),
        corpus: Corpus::Literature,
    }];
    let search = Search::open(root.join("index"))?;
    let staged = search.stage_index(&folders, &Default::default(), |_| {})?;
    let report = search.commit_index(staged, Some("library snapshot"))?;
    assert_eq!(report.indexed, 1);
    assert!(
        report
            .skipped
            .iter()
            .any(|message| message.contains("Page 9"))
    );
    for ignored in ["obsolete", "invalid"] {
        assert!(
            search
                .find(ignored, MatchMode::Exact)?
                .literature
                .is_empty()
        );
    }
    let companion = search.find("companion", MatchMode::Exact)?;
    let hit = &companion.literature[0].hits[0];
    assert_eq!(hit.location, "OCR · Page 2");
    assert!(
        search
            .ocr_page(&article, 2, hit.fingerprint.as_deref().unwrap())?
            .contains("companion")
    );

    let matches = search.find("manuscript", MatchMode::Exact)?;
    let hit = &matches.literature[0].hits[1];
    let fingerprint = hit.fingerprint.as_deref().unwrap();
    assert!(
        !search
            .pdf_hit(&article, 1, hit.start, &hit.matched, fingerprint)?
            .is_empty()
    );
    assert!(
        search
            .render_match(&article, 1, Some((hit.start, &hit.matched, fingerprint)))?
            .1
            .is_some()
    );

    // Rewrite other text without changing either occurrence or its byte offset.
    write_pdf(&article, &["other manuscript second manuscript", ""])?;
    let stale = search
        .pdf_hit(&article, 1, hit.start, &hit.matched, fingerprint)
        .unwrap_err();
    assert!(stale.is::<StalePage>());
    let stale = search
        .render_match(&article, 1, Some((hit.start, &hit.matched, fingerprint)))
        .unwrap_err();
    assert!(stale.is::<StalePage>());

    // A discarded staging attempt leaves both committed text and settings usable.
    let pending = search.stage_index(&[], &Default::default(), |_| {})?;
    drop(pending);
    drop(search);
    let search = Search::open(root.join("index"))?;
    assert_eq!(
        search.committed_payload()?.as_deref(),
        Some("library snapshot")
    );
    assert_eq!(
        search.find("manuscript", MatchMode::Exact)?.literature[0]
            .hits
            .len(),
        2
    );
    drop(search);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn refreshes_the_open_ocr_page_after_an_atomic_save() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let scan = root.path().join("Scan.pdf");
    write_pdf(&scan, &["", ""])?;
    let sidecar = root.path().join("Scan.TXT");
    fs::write(
        &sidecar,
        "---Page 1---\nFirst page\n---Page 2---\nOriginal text\n",
    )?;
    let search = Search::open(root.path().join("index"))?;
    assert_eq!(search.ocr_companion(&scan)?, sidecar);
    let original = search.live_ocr_page(&scan, 2, None)?;
    assert_eq!(original.text.as_deref(), Some("Original text\n"));
    let unchanged = search.live_ocr_page(&scan, 2, Some(&original.revision))?;
    assert_eq!(unchanged.revision, original.revision);
    assert!(unchanged.text.is_none());

    let replacement = root.path().join("saved-text.tmp");
    fs::write(
        &replacement,
        "---Page 1---\nFirst page\n---Page 2---\nRevised text\n",
    )?;
    fs::rename(replacement, &sidecar)?;
    let revised = search.live_ocr_page(&scan, 2, Some(&original.revision))?;
    assert_eq!(revised.text.as_deref(), Some("Revised text\n"));
    assert_ne!(revised.revision, original.revision);
    assert_ne!(revised.fingerprint, original.fingerprint);
    let stale = search
        .ocr_page(&scan, 2, original.fingerprint.as_deref().unwrap())
        .unwrap_err();
    assert!(stale.is::<corpus_search::StalePage>());
    Ok(())
}

fn write_pdf(path: &std::path::Path, pages: &[&str]) -> std::io::Result<()> {
    use std::io::Write;

    let kids = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, text) in pages.iter().enumerate() {
        let contents = format!("BT /F1 14 Tf 50 700 Td ({text}) Tj ET");
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + 2 * i));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{contents}\nendstream",
            contents.len()
        ));
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", i + 1)?;
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    writeln!(pdf, "xref\n0 {size}\n0000000000 65535 f ")?;
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ")?;
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )?;
    fs::write(path, pdf)
}

#[test]
fn ocr_pdf_adds_text_and_bounds_without_changing_the_scan() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("scans");
    fs::create_dir(&folder)?;
    let scan = folder.join("Multilingual.pdf");
    write_pdf(&scan, &["", ""])?;
    let before = fs::read(&scan)?;
    let revision = corpus_search::ocr::file_revision(&scan)?;
    let layout = root.path().join("layout.json");
    fs::write(
        &layout,
        r#"[
      [{"text":"Historische Quelle","x":0.18,"y":0.15,"w":0.48,"h":0.04,"runs":[
          {"text":"Historische","x":0.18,"w":0.32},{"text":" ","x":0.50,"w":0.06},
          {"text":"Quelle","x":0.56,"w":0.10}]}],
      [{"text":"江戸時代の写本","x":0.8,"y":0.14,"w":0.04,"h":0.5,"vertical":true}]
    ]"#,
    )?;
    let search = Search::open(root.path().join("index"))?;
    search.save_ocr_layer(&scan, &revision, &layout, 2)?;
    assert_eq!(fs::read(&scan)?, before);
    let layered = search.preview_pdf(&scan);
    assert_ne!(layered, scan);
    assert!(layered.is_file());
    let folders = [Folder {
        path: folder,
        corpus: Corpus::Mixed,
    }];
    assert!(
        search
            .rebuild(&folders, &Default::default(), |_| {})?
            .needs_ocr
            .is_empty()
    );
    for (query, page) in [("Historische Quelle", 1), ("江戸時代", 2)] {
        let response = search.find(query, MatchMode::Exact)?;
        let document = &response.literature[0];
        let hit = &document.hits[0];
        assert_eq!(document.path, scan.canonicalize()?);
        assert_eq!(hit.page, Some(page));
        assert!(
            !search
                .pdf_hit(
                    &scan,
                    page,
                    hit.start,
                    &hit.matched,
                    hit.fingerprint.as_deref().unwrap()
                )?
                .is_empty()
        );
    }
    let response = search.find("Quelle", MatchMode::Exact)?;
    let hit = &response.literature[0].hits[0];
    let bounds = search.pdf_hit(
        &scan,
        1,
        hit.start,
        &hit.matched,
        hit.fingerprint.as_deref().unwrap(),
    )?;
    assert_eq!(bounds.len(), 1);
    assert!((bounds[0][0] - 0.56 * 612.0).abs() < 1.0, "{bounds:?}");
    assert!((bounds[0][2] - 0.10 * 612.0).abs() < 1.0, "{bounds:?}");
    write_pdf(&scan, &["Replacement", ""])?;
    assert_eq!(search.preview_pdf(&scan), scan);
    Ok(())
}

#[test]
fn folder_scan_changes_only_when_supported_membership_changes() -> anyhow::Result<()> {
    use corpus_search::FolderScan;

    let root = tempfile::tempdir()?;
    let folder = root.path().join("sources");
    fs::create_dir(&folder)?;
    let folders = [Folder {
        path: folder.clone(),
        corpus: Corpus::Mixed,
    }];
    let first = FolderScan::read(&folders, &folders)?.stamp();
    fs::write(folder.join("notes.tmp"), "ignored")?;
    assert_eq!(FolderScan::read(&folders, &folders)?.stamp(), first);
    let nested = folder.join("papers");
    fs::create_dir(&nested)?;
    fs::write(nested.join("Book.txt"), "Tibetan studies")?;
    let with_book = FolderScan::read(&folders, &folders)?.stamp();
    assert_ne!(with_book, first);
    fs::rename(&nested, root.path().join("moved"))?;
    assert_eq!(FolderScan::read(&folders, &folders)?.stamp(), first);
    fs::rename(&folder, root.path().join("unavailable"))?;
    let missing = FolderScan::read(&folders, &folders)?;
    assert_ne!(missing.stamp(), first);
    assert!(FolderScan::read(&folders, &[]).is_err());
    let search = Search::open(root.path().join("index"))?;
    let pending = search.stage_scan(missing, &Default::default(), |_| {})?;
    let report = search.commit_index(pending, None)?;
    assert_eq!(report.unavailable_folders, vec![folder]);
    assert!(report.needs_ocr.is_empty());
    assert!(report.skipped.is_empty());
    Ok(())
}

#[test]
fn refresh_extracts_only_changed_sources_and_removes_stale_results() -> anyhow::Result<()> {
    use corpus_search::FolderScan;
    let root = tempfile::tempdir()?;
    let folder = root.path().join("corpus");
    let fixtures = folder.join("vendor/bundle/gems/spec/fixtures");
    fs::create_dir_all(&fixtures)?;
    fs::write(fixtures.join("test.pdf"), "")?;
    let bundle = folder.join("Example.app/Contents/Resources");
    fs::create_dir_all(&bundle)?;
    fs::write(bundle.join("License.txt"), "generated package")?;
    let output = folder.join("project/target");
    fs::create_dir_all(&output)?;
    fs::write(output.with_file_name("Cargo.toml"), "")?;
    fs::write(output.join("License.txt"), "generated output")?;
    fs::write(folder.join("~$Word.docx"), "owner lock")?;
    fs::write(folder.join("Stable.txt"), "stable repository")?;
    fs::write(folder.join("Remove.txt"), "obsolete repository")?;
    fs::write(folder.join("Edit.txt"), "previous repository")?;
    let pdf = folder.join("Scan.pdf");
    write_pdf(&pdf, &["", ""])?;
    let folders = [Folder {
        path: folder.clone(),
        corpus: Corpus::Mixed,
    }];
    let search = Search::open(root.path().join("index"))?;
    let pending = search.stage_update(
        FolderScan::read(&folders, &folders)?,
        &Default::default(),
        None,
        None,
        false,
        |_| {},
    )?;
    let catalog = pending.catalog.clone();
    let report = search.commit_index(pending, None)?;
    assert_eq!(report.indexed, 3);
    assert_eq!(report.needs_ocr, vec![pdf.canonicalize()?]);
    assert!(report.skipped.is_empty());

    fs::remove_file(folder.join("Remove.txt"))?;
    fs::write(folder.join("Edit.txt"), "updated repository")?;
    fs::write(folder.join("Added.txt"), "added repository")?;
    fs::write(
        pdf.with_extension("txt"),
        "---Page 2---\nrecognized repository\n",
    )?;
    let progress = std::cell::RefCell::new(Vec::new());
    let pending = search.stage_update(
        FolderScan::read(&folders, &folders)?,
        &Default::default(),
        Some(&catalog),
        None,
        false,
        |message| progress.borrow_mut().push(message.to_owned()),
    )?;
    assert_eq!(progress.borrow().len(), 3);
    assert!(
        progress
            .borrow()
            .iter()
            .all(|message| !message.contains("Stable.txt"))
    );
    let updated = pending.catalog.clone();
    let report = search.commit_index(pending, None)?;
    assert_eq!(report.indexed, 4);
    assert!(report.needs_ocr.is_empty());
    assert!(report.skipped.is_empty());
    for query in [
        "stable repository",
        "added repository",
        "updated repository",
    ] {
        assert_eq!(search.find(query, MatchMode::Exact)?.literature.len(), 1);
    }
    for query in ["obsolete repository", "previous repository"] {
        assert!(search.find(query, MatchMode::Exact)?.literature.is_empty());
    }
    let hit = search
        .find("recognized repository", MatchMode::Exact)?
        .literature
        .remove(0);
    assert_eq!(hit.hits[0].page, Some(2));

    let staged = search.stage_update(
        FolderScan::read(&[], &folders)?,
        &Default::default(),
        Some(&updated),
        None,
        false,
        |_| panic!("Removing sources must not extract documents"),
    )?;
    assert_eq!(search.commit_index(staged, None)?.indexed, 0);
    assert!(!search.has_documents());
    Ok(())
}

#[test]
fn exact_tibetan_spelling_matches_the_same_occurrences_in_both_scripts() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("sources");
    fs::create_dir(&folder)?;
    fs::write(
        folder.join("Rulings.txt"),
        "ཞལ་ལྕེ་བཅད། ཞལ་ལྕེའི་གཞུང་། ཞལ་ཆེ། ཞལ་ལྕེ།",
    )?;
    fs::write(
        folder.join("Article.txt"),
        "The article cites zhal lce, zhal lce'i, zhal lce’i, and zhal che. It quotes ཞལ་ལྕེ།",
    )?;
    let search = Search::open(root.path().join("index"))?;
    search.rebuild(
        &[Folder {
            path: folder,
            corpus: Corpus::Mixed,
        }],
        &Default::default(),
        |_| {},
    )?;
    let wylie = search.find("zhal lce", MatchMode::Exact)?;
    assert_eq!(wylie.project[0].hits.len(), 2);
    assert_eq!(wylie.literature[0].hits.len(), 2);
    let expected = serde_json::to_value(wylie)?;
    for query in ["ཞལ་ལྕེ", "ཞལ་ལྕེ་"] {
        let actual = search.find(query, MatchMode::Exact)?;
        assert_eq!(serde_json::to_value(actual)?, expected, "{query}");
    }
    let genitive = search.find("zhal lce'i", MatchMode::Exact)?;
    assert_eq!(genitive.project[0].hits.len(), 1);
    assert_eq!(genitive.literature[0].hits.len(), 2);
    assert_eq!(
        serde_json::to_value(search.find("ཞལ་ལྕེའི", MatchMode::Exact)?)?,
        serde_json::to_value(genitive)?,
    );
    Ok(())
}

#[test]
fn search_preserves_unicode_phrases_and_exact_punctuation() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("corpus");
    fs::create_dir(&folder)?;
    fs::write(
        folder.join("Notes.txt"),
        "Fullwidth Ａ cafe\u{301}. A note: \"A\\B\". 江戸時代の記録。",
    )?;
    let search = Search::open(root.path().join("index"))?;
    search.rebuild(
        &[Folder {
            path: folder,
            corpus: Corpus::Literature,
        }],
        &Default::default(),
        |_| {},
    )?;
    let unicode = search.find("a café", MatchMode::Flexible)?;
    assert_eq!(unicode.literature[0].hits[0].matched, "Ａ cafe\u{301}");
    let cjk = search.find("江戸時代", MatchMode::Flexible)?;
    assert_eq!(cjk.literature[0].hits[0].matched, "江戸時代");
    let exact = search.find("\"A\\B\"", MatchMode::Exact)?;
    assert_eq!(exact.literature[0].hits[0].matched, "\"A\\B\"");
    Ok(())
}
