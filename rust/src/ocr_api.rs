use crate::{App, error, selected_file, start_index};
use anyhow::{Result, ensure};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use corpus_search::ocr::{Job, Runner, Workspace, ensure_no_sidecar, file_revision};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinSet;
use uuid::Uuid;

pub struct Ocr {
    runner: Runner,
    state: Mutex<Session>,
}

#[derive(Default)]
struct Session {
    activity: Option<String>,
    sign_in_url: Option<String>,
    workspace: Option<Workspace>,
    message: Option<String>,
    failed: bool,
    running: bool,
    jobs: Vec<FileProgress>,
    approval: Option<Approval>,
}

#[derive(Serialize)]
pub struct View {
    client: bool,
    signed_in: bool,
    activity: Option<String>,
    sign_in_url: Option<String>,
    workspace: Option<Workspace>,
    message: Option<String>,
    failed: bool,
    running: bool,
    jobs: Vec<FileProgress>,
}

#[derive(Deserialize)]
pub struct Prepare {
    paths: Vec<PathBuf>,
    #[serde(flatten)]
    job: Job,
}

#[derive(Clone, Serialize)]
pub struct Approval {
    ticket: Uuid,
    files: Vec<ApprovedFile>,
    workspace: Option<Workspace>,
    job: Job,
}

#[derive(Clone, Serialize)]
struct ApprovedFile {
    path: PathBuf,
    pages: u32,
    #[serde(skip)]
    revision: String,
}

#[derive(Clone, Serialize)]
struct FileProgress {
    path: PathBuf,
    status: FileStatus,
    message: String,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum FileStatus {
    Queued,
    Running,
    Saved,
    Failed,
}

#[derive(Deserialize)]
pub struct Run {
    ticket: Uuid,
}

impl Ocr {
    pub fn busy(&self) -> bool {
        let session = self.state.lock().unwrap();
        session.running || session.activity.is_some()
    }

    pub fn new(directory: PathBuf) -> Self {
        Self {
            runner: Runner::new(directory),
            state: Mutex::new(Session::default()),
        }
    }

    fn view(&self) -> View {
        let session = self.state.lock().unwrap();
        View {
            client: self.runner.client().is_some(),
            signed_in: self.runner.has_sign_in(),
            activity: session.activity.clone(),
            sign_in_url: session.sign_in_url.clone(),
            workspace: session.workspace.clone(),
            message: session.message.clone(),
            failed: session.failed,
            running: session.running,
            jobs: session.jobs.clone(),
        }
    }

    fn reserve(&self, activity: &str) -> Result<()> {
        let mut session = self.state.lock().unwrap();
        ensure!(
            !session.running && session.activity.is_none(),
            "Wait for the current OCR operation to finish."
        );
        session.activity = Some(activity.to_owned());
        session.sign_in_url = None;
        session.approval = None;
        session.message = None;
        session.failed = false;
        Ok(())
    }

    fn update_file(&self, index: usize, status: FileStatus, message: impl Into<String>) {
        let mut session = self.state.lock().unwrap();
        let file = &mut session.jobs[index];
        file.status = status;
        file.message = message.into();
    }

    fn finish(&self, result: Result<String>) {
        let mut session = self.state.lock().unwrap();
        session.activity = None;
        session.sign_in_url = None;
        session.failed = result.is_err();
        session.message = Some(result.unwrap_or_else(|problem| problem.to_string()));
    }
}

pub async fn status(State(app): State<Arc<App>>) -> Json<View> {
    Json(app.ocr.view())
}

pub async fn connect(State(app): State<Arc<App>>) -> Response {
    if let Err(problem) = app.ocr.reserve("Complete sign-in in your browser…") {
        return error(problem);
    }
    tokio::task::spawn_blocking(move || {
        let result = app
            .ocr
            .runner
            .connect(
                |code| {
                    app.ocr.state.lock().unwrap().activity = Some(format!(
                        "Complete sign-in in your browser. Modal code {code}"
                    ));
                },
                |url| app.ocr.state.lock().unwrap().sign_in_url = Some(url.to_owned()),
            )
            .map(|workspace| {
                let message = format!("Connected to {}.", workspace.name);
                app.ocr.state.lock().unwrap().workspace = Some(workspace);
                message
            });
        app.ocr.finish(result);
    });
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"started": true})),
    )
        .into_response()
}

fn eligible_source(app: &App, path: &Path) -> Result<PathBuf> {
    let folders = app.status.lock().unwrap().library.folders.clone();
    let path = selected_file(path, &folders)?;
    ensure!(
        app.status
            .lock()
            .unwrap()
            .library
            .report
            .needs_ocr
            .contains(&path),
        "Choose a PDF from Needs OCR."
    );
    ensure!(
        app.search.preview_pdf(&path) == path,
        "A searchable copy already exists. Refresh the index to use it."
    );
    Ok(path)
}

pub async fn prepare(State(app): State<Arc<App>>, Json(input): Json<Prepare>) -> Response {
    if let Err(problem) = (|| {
        input.job.validate()?;
        ensure!(!input.paths.is_empty(), "Choose at least one PDF.");
        ensure!(
            input.job.engine.uses_modal() || input.paths.len() == 1,
            "Choose one PDF for Apple Vision."
        );
        app.ocr.reserve("Checking the selected PDFs…")
    })() {
        return error(problem);
    }
    match tokio::task::spawn_blocking(move || {
        let result = (|| {
            let mut files = Vec::new();
            let mut seen = HashSet::new();
            for path in input.paths {
                let file = (|| -> Result<ApprovedFile> {
                    let path = eligible_source(&app, &path)?;
                    ensure_no_sidecar(&path)?;
                    let revision = file_revision(&path)?;
                    let pages = app.search.ocr_scan_pages(&path)?;
                    ensure!(pages > 0, "The PDF has no pages.");
                    ensure!(
                        file_revision(&path)? == revision,
                        "The PDF changed while checking it. Try again."
                    );
                    Ok(ApprovedFile {
                        path,
                        pages,
                        revision,
                    })
                })()
                .map_err(|problem| anyhow::anyhow!("{} · {problem:#}", path.display()))?;
                if seen.insert(file.path.clone()) {
                    files.push(file);
                }
            }
            let workspace = if input.job.engine.uses_modal() {
                Some(app.ocr.runner.workspace()?)
            } else {
                None
            };
            Ok::<_, anyhow::Error>(Approval {
                ticket: Uuid::new_v4(),
                files,
                workspace,
                job: input.job,
            })
        })();
        let mut session = app.ocr.state.lock().unwrap();
        session.activity = None;
        if let Ok(approval) = &result {
            if let Some(workspace) = &approval.workspace {
                session.workspace = Some(workspace.clone());
            }
            session.approval = Some(approval.clone());
        }
        result
    })
    .await
    {
        Ok(Ok(approval)) => Json(approval).into_response(),
        Ok(Err(problem)) => error(problem),
        Err(problem) => error(problem),
    }
}

pub async fn run(State(app): State<Arc<App>>, Json(input): Json<Run>) -> Response {
    let approval = {
        let mut session = app.ocr.state.lock().unwrap();
        if session.running || session.activity.is_some() {
            return error("Wait for the current OCR operation to finish.");
        }
        if session.approval.as_ref().map(|approval| approval.ticket) != Some(input.ticket) {
            return error("Review the selected PDFs before starting OCR.");
        }
        let approval = session.approval.take().expect("verified approval");
        session.jobs = approval
            .files
            .iter()
            .map(|file| FileProgress {
                path: file.path.clone(),
                status: FileStatus::Queued,
                message: "Queued".to_owned(),
            })
            .collect();
        session.running = true;
        session.message = None;
        session.failed = false;
        approval
    };
    tokio::spawn(run_batch(app, approval));
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"started": true})),
    )
        .into_response()
}

async fn run_batch(app: Arc<App>, approval: Approval) {
    const PARALLEL_FILES: usize = 2;
    let mut workers = JoinSet::new();
    for (index, file) in approval.files.into_iter().enumerate() {
        let app = app.clone();
        let job = approval.job.clone();
        let workspace = approval.workspace.clone();
        workers.spawn(run_file(app, index, file, job, workspace));
        if workers.len() == PARALLEL_FILES {
            workers.join_next().await;
        }
    }
    while workers.join_next().await.is_some() {}

    let (saved, failed) = {
        let session = app.ocr.state.lock().unwrap();
        let saved = session
            .jobs
            .iter()
            .filter(|file| file.status == FileStatus::Saved)
            .count();
        (saved, session.jobs.len() - saved)
    };
    if saved > 0 {
        while start_index(app.clone(), |_| Ok(())).status() == StatusCode::CONFLICT {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    let mut session = app.ocr.state.lock().unwrap();
    session.running = false;
    session.failed = failed > 0;
    session.message = Some(if failed == 0 {
        if saved == 1 {
            "1 PDF completed.".to_owned()
        } else {
            format!("{saved} PDFs completed.")
        }
    } else {
        format!("{saved} completed · {failed} failed.")
    });
}

async fn run_file(
    app: Arc<App>,
    index: usize,
    file: ApprovedFile,
    job: Job,
    workspace: Option<Workspace>,
) {
    app.ocr
        .update_file(index, FileStatus::Running, "Checking the PDF…");
    let worker = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        let path = eligible_source(&worker, &file.path)?;
        worker.ocr.runner.transcribe(
            &worker.search,
            &path,
            file.pages,
            &file.revision,
            &job,
            workspace.as_ref(),
            |activity| worker.ocr.update_file(index, FileStatus::Running, activity),
        )
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|result| result);
    match result {
        Ok(completed) => {
            let mut message = if let Some(sidecar) = completed.sidecar {
                let name = sidecar.file_name().unwrap_or_default().to_string_lossy();
                format!("Saved {name}.")
            } else {
                "Saved a searchable PDF copy.".to_owned()
            };
            if let Some(path) = completed.cleanup {
                message.push_str(&format!(
                    " A temporary upload may remain at {path} in your Modal workspace."
                ));
            }
            app.ocr.update_file(index, FileStatus::Saved, message);
        }
        Err(problem) => app
            .ocr
            .update_file(index, FileStatus::Failed, format!("{problem:#}")),
    }
}
