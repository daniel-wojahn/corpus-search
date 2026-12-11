mod bdrc;
mod dictionary;
mod ocr_api;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use corpus_search::{
    Corpus, FileCatalog, Folder, FolderScan, MatchMode, Report, Search, StalePage,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Library {
    folders: Vec<Folder>,
    report: Report,
    #[serde(default)]
    overrides: BTreeMap<PathBuf, Corpus>,
    #[serde(default)]
    source_stamp: Option<u64>,
    #[serde(default)]
    source_files: Option<BTreeSet<PathBuf>>,
    #[serde(default)]
    catalog: Option<FileCatalog>,
}

#[derive(Default)]
struct Status {
    library: Library,
    progress: Option<String>,
    error: Option<String>,
    generation: u64,
    startup_check: Option<StartupCheck>,
}

#[derive(Serialize)]
struct StartupCheck {
    folders: usize,
    unavailable: usize,
    files: usize,
    changes: Option<FileChanges>,
}

#[derive(Serialize)]
struct FileChanges {
    added: usize,
    removed: usize,
}

#[derive(Serialize)]
struct StatusView<'a> {
    folders: &'a [Folder],
    report: &'a Report,
    overrides: &'a BTreeMap<PathBuf, Corpus>,
    progress: Option<&'a str>,
    error: Option<&'a str>,
    generation: u64,
    startup_check: Option<&'a StartupCheck>,
}

struct App {
    search: Search,
    status: Mutex<Status>,
    dictionary: PathBuf,
    ocr: ocr_api::Ocr,
}

#[derive(Deserialize)]
struct SearchInput {
    q: String,
    mode: MatchMode,
}

#[derive(Deserialize)]
struct PageInput {
    path: PathBuf,
    page: u32,
    start: Option<usize>,
    text: Option<String>,
    fingerprint: Option<String>,
}

#[derive(Deserialize)]
struct ClassificationInput {
    path: PathBuf,
    corpus: Option<Corpus>,
}

#[derive(Deserialize)]
struct FolderRemoval {
    path: PathBuf,
}

fn error(message: impl std::fmt::Display) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"error": message.to_string()})),
    )
        .into_response()
}

fn page(mime: &'static str, text: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store"),
       (header::CONTENT_SECURITY_POLICY, "default-src 'self'; style-src 'self'; img-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'"),
       (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
       (header::REFERRER_POLICY, "no-referrer")], text).into_response()
}

#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::var_os("CORPUS_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
                .join("Library/Application Support/Corpus Search")
        });
    std::fs::create_dir_all(&dir)?;
    let corpus = Search::open(dir.join("index-v1"))?;
    let legacy = dir.join("folders.json");
    let library = if let Some(payload) = corpus.committed_payload()? {
        serde_json::from_str(&payload).context("Load committed corpus folders")?
    } else if legacy.is_file() {
        serde_json::from_slice(&std::fs::read(&legacy)?).context("Load saved corpus folders")?
    } else {
        Library::default()
    };
    let app = Arc::new(App {
        search: corpus,
        status: Mutex::new(Status {
            library,
            progress: Some("Checking your folders…".to_owned()),
            ..Status::default()
        }),
        dictionary: dir.join("steinert.sqlite3"),
        ocr: ocr_api::Ocr::new(dir.join("ocr")),
    });

    // The random path is a session capability. Bind to loopback only and never enable CORS.
    let prefix = format!("/{}", Uuid::new_v4().simple());
    let route = |suffix: &str| format!("{prefix}/{suffix}");
    let router = Router::new()
        .route(
            &route(""),
            get(|| async { page("text/html; charset=utf-8", include_str!("../ui/index.html")) }),
        )
        .route(
            &route("app.css"),
            get(|| async { page("text/css; charset=utf-8", include_str!("../ui/app.css")) }),
        )
        .route(
            &route("favicon.png"),
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../ui/favicon.png").as_slice(),
                )
            }),
        )
        .route(
            &route("app.js"),
            get(|| async {
                page(
                    "text/javascript; charset=utf-8",
                    include_str!("../ui/app.js"),
                )
            }),
        )
        .route(&route("api/status"), get(status))
        .route(&route("api/reindex"), post(reindex))
        .route(&route("api/folders/remove"), post(remove_folder))
        .route(&route("api/classification"), post(classify_file))
        .route(&route("api/search"), get(search))
        .route(&route("api/dictionary"), get(dictionary_lookup))
        .route(&route("api/bdrc"), get(bdrc_lookup))
        .route(&route("api/page"), get(render))
        .route(&route("api/pdf-hit"), get(pdf_hit))
        .route(&route("api/page-text"), get(ocr_page))
        .route(&route("api/ocr-companion"), get(ocr_companion))
        .route(&route("api/ocr-preview"), get(ocr_preview))
        .route(&route("api/word-source"), get(word_source))
        .route(&route("api/ocr/status"), get(ocr_api::status))
        .route(&route("api/ocr/connect"), post(ocr_api::connect))
        .route(&route("api/ocr/prepare"), post(ocr_api::prepare))
        .route(&route("api/ocr/run"), post(ocr_api::run))
        .with_state(app.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    println!("http://{}{prefix}/", listener.local_addr()?);
    std::io::stdout().flush()?;
    tokio::spawn(watch_folders(app));
    Ok(axum::serve(listener, router).await?)
}

fn check_startup(app: &App) {
    let mut library = app.status.lock().unwrap().library.clone();
    let result = (|| {
        let scan = FolderScan::read(&library.folders, &library.folders)?;
        let matches_previous =
            library.catalog.is_some() && library.source_stamp == Some(scan.stamp());
        let files = scan.paths().cloned().collect::<BTreeSet<_>>();
        let changes = library
            .source_files
            .as_ref()
            .map(|previous| FileChanges {
                added: files.difference(previous).count(),
                removed: previous.difference(&files).count(),
            })
            .or_else(|| {
                matches_previous.then_some(FileChanges {
                    added: 0,
                    removed: 0,
                })
            });
        let check = StartupCheck {
            folders: library.folders.len(),
            unavailable: scan.unavailable_count(),
            files: files.len(),
            changes,
        };
        if !matches_previous
            && (!library.folders.is_empty()
                || app.search.has_documents()
                || library.report.indexed != 0
                || !library.report.needs_ocr.is_empty()
                || !library.report.skipped.is_empty())
        {
            app.status.lock().unwrap().progress = Some("Updating the search index…".to_owned());
            commit_scan(app, library, scan, false)?;
        } else if matches_previous && library.source_files.is_none() {
            library.source_files = Some(files);
            app.search.save_payload(&serde_json::to_string(&library)?)?;
            app.status.lock().unwrap().library = library;
        }
        Ok::<_, anyhow::Error>(check)
    })();
    let mut state = app.status.lock().unwrap();
    state.progress = None;
    match result {
        Ok(check) => state.startup_check = Some(check),
        Err(error) => state.error = Some(format!("Could not check the search folders · {error:#}")),
    }
}

async fn watch_folders(app: Arc<App>) {
    let startup = app.clone();
    let _ = tokio::task::spawn_blocking(move || check_startup(&startup)).await;
    loop {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let worker = app.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if worker.ocr.busy() {
                return;
            }
            let (folders, stamp) = {
                let state = worker.status.lock().unwrap();
                if state.progress.is_some() || state.library.folders.is_empty() {
                    return;
                }
                (state.library.folders.clone(), state.library.source_stamp)
            };
            if FolderScan::read(&folders, &folders).is_ok_and(|scan| Some(scan.stamp()) != stamp)
                && !worker.ocr.busy()
            {
                start_index(worker, move |library| {
                    ensure!(
                        library.folders == folders && library.source_stamp == stamp,
                        "Search folders have changed."
                    );
                    Ok(())
                });
            }
        })
        .await;
    }
}

async fn status(State(app): State<Arc<App>>) -> Response {
    let state = app.status.lock().unwrap();
    Json(StatusView {
        folders: &state.library.folders,
        report: &state.library.report,
        overrides: &state.library.overrides,
        progress: state.progress.as_deref(),
        error: state.error.as_deref(),
        generation: state.generation,
        startup_check: state.startup_check.as_ref(),
    })
    .into_response()
}

async fn reindex(State(app): State<Arc<App>>, Json(folders): Json<Vec<Folder>>) -> Response {
    if folders.len() > 40 {
        return error("Choose up to 40 folders.");
    }
    if folders.iter().any(|folder| !folder.path.is_absolute()) {
        return error("Enter an absolute folder path.");
    }
    queue_index(
        app,
        move |library| {
            library.folders = folders;
            Ok(())
        },
        true,
    )
}

async fn remove_folder(State(app): State<Arc<App>>, Json(input): Json<FolderRemoval>) -> Response {
    start_index(app, move |library| {
        library.folders.retain(|folder| folder.path != input.path);
        Ok(())
    })
}

async fn classify_file(
    State(app): State<Arc<App>>,
    Json(input): Json<ClassificationInput>,
) -> Response {
    if input.corpus == Some(Corpus::Mixed) {
        return error("Choose a specific collection for this file.");
    }
    start_index(app, move |library| {
        let path = selected_file(&input.path, &library.folders)?;
        if let Some(corpus) = input.corpus {
            library.overrides.insert(path, corpus);
        } else {
            library.overrides.remove(&path);
        }
        Ok(())
    })
}

fn start_index(app: Arc<App>, change: impl FnOnce(&mut Library) -> Result<()>) -> Response {
    queue_index(app, change, false)
}

fn queue_index(
    app: Arc<App>,
    change: impl FnOnce(&mut Library) -> Result<()>,
    retry_errors: bool,
) -> Response {
    let (library, saved_folders) = {
        let mut state = app.status.lock().unwrap();
        if state.progress.is_some() {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error": "Indexing is already running."})),
            )
                .into_response();
        }
        let mut library = state.library.clone();
        if let Err(problem) = change(&mut library) {
            return error(problem);
        }
        state.error = None;
        state.progress = Some("Reading folders…".to_owned());
        (library, state.library.folders.clone())
    };
    tokio::task::spawn_blocking(move || {
        let result = FolderScan::read(&library.folders, &saved_folders)
            .and_then(|scan| commit_scan(&app, library, scan, retry_errors));
        let mut state = app.status.lock().unwrap();
        state.progress = None;
        state.error = result.err().map(|error| format!("{error:#}"));
    });
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"started": true})),
    )
        .into_response()
}

fn commit_scan(
    app: &App,
    mut library: Library,
    scan: FolderScan,
    retry_errors: bool,
) -> Result<()> {
    library.source_stamp = Some(scan.stamp());
    library.source_files = Some(scan.paths().cloned().collect());
    let staged = app.search.stage_update(
        scan,
        &library.overrides,
        library.catalog.as_ref(),
        library
            .catalog
            .is_none()
            .then_some(library.report.skipped.as_slice()),
        retry_errors,
        |message| app.status.lock().unwrap().progress = Some(message.to_owned()),
    )?;
    library.report = staged.report.clone();
    library.catalog = Some(staged.catalog.clone());
    let payload = serde_json::to_string(&library)?;
    let mut state = app.status.lock().unwrap();
    app.search.commit_index(staged, Some(&payload))?;
    state.library = library;
    state.generation += 1;
    Ok(())
}

async fn search(State(app): State<Arc<App>>, Query(input): Query<SearchInput>) -> Response {
    match tokio::task::spawn_blocking(move || app.search.find(&input.q, input.mode)).await {
        Ok(Ok(response)) => Json(response).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

#[derive(Deserialize)]
struct DictionaryInput {
    q: String,
    #[serde(default)]
    mode: dictionary::Mode,
}

async fn dictionary_lookup(
    State(app): State<Arc<App>>,
    Query(input): Query<DictionaryInput>,
) -> Response {
    match tokio::task::spawn_blocking(move || {
        dictionary::lookup(&app.dictionary, &app.search, &input.q, input.mode)
    })
    .await
    {
        Ok(Ok(response)) => Json(response).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

async fn bdrc_lookup(
    State(app): State<Arc<App>>,
    Query(input): Query<DictionaryInput>,
) -> Response {
    match tokio::task::spawn_blocking(move || {
        let term = app.search.dictionary_wylie(input.q.trim())?;
        bdrc::lookup(term.trim())
    })
    .await
    {
        Ok(Ok(response)) => Json(response).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

fn selected_file(path: &Path, folders: &[Folder]) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .context("The original file is unavailable")?;
    ensure!(
        path.is_file()
            && folders.iter().any(|folder| folder
                .path
                .canonicalize()
                .is_ok_and(|root| path.starts_with(root))),
        "Choose a file in a search folder."
    );
    Ok(path)
}

fn page_error(problem: anyhow::Error) -> Response {
    if problem.is::<StalePage>() {
        (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": problem.to_string()})),
        )
            .into_response()
    } else {
        error(problem)
    }
}

async fn pdf_hit(State(app): State<Arc<App>>, Query(input): Query<PageInput>) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let file = selected_file(&input.path, &folders)?;
        let (start, text) = input
            .start
            .zip(input.text.as_deref())
            .context("Choose a match.")?;
        let fingerprint = input
            .fingerprint
            .as_deref()
            .context("Search again before opening this match.")?;
        let source_revision = corpus_search::ocr::file_revision(&file)?;
        let preview = app.search.preview_pdf(&file);
        let revision = corpus_search::ocr::file_revision(&preview)?;
        let bounds = app
            .search
            .pdf_hit(&file, input.page, start, text, fingerprint)?;
        if corpus_search::ocr::file_revision(&file)? != source_revision
            || app.search.preview_pdf(&file) != preview
            || corpus_search::ocr::file_revision(&preview)? != revision
        {
            return Err(StalePage.into());
        }
        Ok::<_, anyhow::Error>(serde_json::json!({
            "path": preview, "bounds": bounds, "revision": revision,
            "sourcePath": file, "sourceRevision": source_revision
        }))
    })
    .await
    {
        Ok(Ok(response)) => Json(response).into_response(),
        Ok(Err(problem)) => page_error(problem),
        Err(problem) => error(problem),
    }
}

#[derive(Deserialize)]
struct SourceInput {
    path: PathBuf,
}

async fn ocr_companion(State(app): State<Arc<App>>, Query(input): Query<SourceInput>) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let path = selected_file(&input.path, &folders)?;
        ensure!(
            corpus_search::extension(&path) == "pdf",
            "Choose a PDF with companion OCR text."
        );
        app.search.ocr_companion(&path)
    })
    .await
    {
        Ok(Ok(path)) => Json(serde_json::json!({"path": path})).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

#[derive(Deserialize)]
struct OcrPreviewInput {
    path: PathBuf,
    page: u32,
    revision: Option<String>,
}

async fn ocr_preview(
    State(app): State<Arc<App>>,
    Query(input): Query<OcrPreviewInput>,
) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let path = selected_file(&input.path, &folders)?;
        app.search
            .live_ocr_page(&path, input.page, input.revision.as_deref())
    })
    .await
    {
        Ok(Ok(page)) => Json(page).into_response(),
        Ok(Err(problem)) => page_error(problem),
        Err(problem) => error(problem),
    }
}

async fn word_source(State(app): State<Arc<App>>, Query(input): Query<SourceInput>) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let path = selected_file(&input.path, &folders)?;
        ensure!(
            matches!(corpus_search::extension(&path).as_str(), "doc" | "docx"),
            "Choose a Word document."
        );
        let revision = corpus_search::ocr::file_revision(&path)?;
        Ok::<_, anyhow::Error>(serde_json::json!({"path": path, "revision": revision}))
    })
    .await
    {
        Ok(Ok(source)) => Json(source).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

async fn ocr_page(State(app): State<Arc<App>>, Query(input): Query<PageInput>) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let file = selected_file(&input.path, &folders)?;
        let fingerprint = input
            .fingerprint
            .as_deref()
            .context("Search again before opening this match.")?;
        app.search.ocr_page(&file, input.page, fingerprint)
    })
    .await
    {
        Ok(Ok(text)) => Json(serde_json::json!({"text": text})).into_response(),
        Ok(Err(problem)) => page_error(problem),
        Err(problem) => error(problem),
    }
}

async fn render(State(app): State<Arc<App>>, Query(input): Query<PageInput>) -> Response {
    let folders = app.status.lock().unwrap().library.folders.clone();
    match tokio::task::spawn_blocking(move || {
        let file = selected_file(&input.path, &folders)?;
        let hit = match input.start.zip(input.text.as_deref()) {
            Some((start, text)) => {
                let fingerprint = input
                    .fingerprint
                    .as_deref()
                    .context("Search again before opening this match.")?;
                Some((start, text, fingerprint))
            }
            None => None,
        };
        app.search.render_match(&file, input.page, hit)
    })
    .await
    {
        Ok(Ok((bytes, top))) => {
            let mut response = (
                [
                    (header::CONTENT_TYPE, "image/png"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes,
            )
                .into_response();
            if let Some(top) = top {
                response
                    .headers_mut()
                    .insert("x-corpus-hit-y", top.to_string().parse().unwrap());
            }
            response
        }
        Ok(Err(problem)) => page_error(problem),
        Err(problem) => error(problem),
    }
}
