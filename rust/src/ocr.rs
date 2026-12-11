use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, Permissions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Workspace {
    pub name: String,
    pub id: String,
}

pub struct Runner {
    directory: PathBuf,
    script: PathBuf,
}

pub struct Completed {
    pub sidecar: Option<PathBuf>,
    pub cleanup: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    #[default]
    Yigdzin,
    Vision,
}

impl Engine {
    pub fn uses_modal(self) -> bool {
        matches!(self, Self::Yigdzin)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Job {
    #[serde(default)]
    pub engine: Engine,
    #[serde(default)]
    pub language: String,
}

impl Job {
    pub fn validate(&self) -> Result<()> {
        let valid = match self.engine {
            Engine::Yigdzin => self.language.is_empty(),
            Engine::Vision => matches!(
                self.language.as_str(),
                "auto"
                    | "en-US"
                    | "de-DE"
                    | "fr-FR"
                    | "es-ES"
                    | "it-IT"
                    | "pt-BR"
                    | "nl-NL"
                    | "ko-KR"
                    | "zh-Hans"
                    | "zh-Hant"
                    | "ja-JP"
            ),
        };
        ensure!(valid, "Choose an OCR language supported by this engine.");
        Ok(())
    }
}

impl Runner {
    pub fn new(directory: PathBuf) -> Self {
        let script = std::env::var_os("CORPUS_OCR_SCRIPT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ocr/yigdzin.py"));
        Self { directory, script }
    }

    fn private_directory(&self) -> Result<()> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        fs::set_permissions(&self.directory, Permissions::from_mode(0o700))?;
        Ok(())
    }

    fn config(&self) -> PathBuf {
        self.directory.join("modal.toml")
    }

    pub fn has_sign_in(&self) -> bool {
        self.config().is_file()
    }

    pub fn client(&self) -> Option<PathBuf> {
        ["CORPUS_MODAL", "CORPUS_BUNDLED_MODAL"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .find(|path| is_client(path))
    }

    pub fn connect(&self, show_code: impl Fn(&str), show_url: impl Fn(&str)) -> Result<Workspace> {
        let client = self.require_client()?;
        self.private_directory()?;
        let temporary = tempfile::tempdir_in(&self.directory)?;
        let config = temporary.path().join("modal.toml");
        let mut child = modal_command(&client, &config)?
            .args(["token", "new", "--activate", "--verify"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Start Modal sign-in")?;
        let stdout = child
            .stdout
            .take()
            .context("Read the Modal sign-in status")?;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let line = line.trim();
            if line.starts_with("https://modal.com/")
                && line.len() <= 2048
                && line.bytes().all(|c| c.is_ascii_graphic())
            {
                show_url(line);
            }
            if let Some(code) = line.strip_prefix("Enter this code: ") {
                if (4..=32).contains(&code.len())
                    && code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                {
                    show_code(code);
                }
            }
        }
        ensure!(
            child.wait()?.success(),
            "Modal sign-in did not finish. Choose Connect Modal to retry."
        );
        let workspace = verified_workspace(&client, &config)?;
        fs::set_permissions(&config, Permissions::from_mode(0o600))?;
        fs::rename(config, self.config()).context("Save this user's Modal connection")?;
        Ok(workspace)
    }

    pub fn workspace(&self) -> Result<Workspace> {
        verified_workspace(&self.require_client()?, &self.config())
    }

    pub fn transcribe(
        &self,
        search: &crate::Search,
        pdf: &Path,
        pages: u32,
        approved_revision: &str,
        job: &Job,
        approved_workspace: Option<&Workspace>,
        progress: impl Fn(&str),
    ) -> Result<Completed> {
        self.private_directory()?;
        let temporary = tempfile::tempdir_in(&self.directory)?;
        let modal = if job.engine.uses_modal() {
            let client = self.require_client()?;
            ensure!(self.has_sign_in(), "Connect your Modal workspace first.");
            let config = temporary.path().join("modal.toml");
            fs::copy(self.config(), &config).context("Prepare the approved Modal connection")?;
            fs::set_permissions(&config, Permissions::from_mode(0o600))?;
            let actual = verified_workspace(&client, &config)?;
            ensure!(
                Some(&actual) == approved_workspace,
                "The Modal workspace changed. Review the upload again."
            );
            Some((client, config))
        } else {
            None
        };
        ensure_scan_unchanged(pdf, approved_revision)?;
        ensure_no_sidecar(pdf)?;

        progress("Preparing the PDF…");
        let staged = temporary.path().join("input.pdf");
        fs::copy(pdf, &staged).context("Prepare the local PDF for OCR")?;
        ensure_scan_unchanged(pdf, approved_revision)?;
        ensure_no_sidecar(pdf)?;

        let output = staged.with_extension("json");
        let cleanup = if let Some((client, config)) = modal {
            progress("Uploading and recognizing text on Modal…");
            let mut command = modal_command(&client, &config)?;
            ensure!(self.script.is_file(), "The bundled OCR runner is missing.");
            command
                .arg("run")
                .arg(&self.script)
                .arg("--pdf")
                .arg(&staged);
            run_command(&mut command, true, "Recognizing text on Modal", &progress)?
        } else {
            let helper =
                std::env::var_os("CORPUS_OCR_TOOL").context("The Mac OCR tool is missing.")?;
            progress("Reading the scan with Apple Vision…");
            let recognize = |profile| {
                run_command(
                    Command::new(&helper)
                        .arg(profile)
                        .arg(&staged)
                        .arg(&output)
                        .arg(&job.language),
                    false,
                    "Apple Vision",
                    &progress,
                )
            };
            if let Err(problem) = recognize("vision") {
                let fallback = match job.language.as_str() {
                    "auto" | "zh-Hans" | "zh-Hant" => "vision-legacy",
                    "en-US" | "de-DE" | "fr-FR" | "es-ES" | "it-IT" | "pt-BR" => "vision-fast",
                    _ => return Err(problem),
                };
                progress("Retrying with Apple Vision…");
                recognize(fallback)?;
            }
            None
        };

        progress("Saving searchable text…");
        ensure_scan_unchanged(pdf, approved_revision)?;
        let result = if matches!(job.engine, Engine::Yigdzin) {
            let text = fs::read_to_string(staged.with_extension("txt"))
                .context("Yigdzin did not produce readable OCR text")?;
            publish_result(pdf, &text, pages).map(Some)
        } else {
            search
                .save_ocr_layer(pdf, approved_revision, &output, pages)
                .map(|_| None)
        };
        let sidecar = result.map_err(|problem| {
            if let Some(path) = &cleanup {
                problem.context(format!(
                    "A temporary upload may remain at {path} in your Modal workspace"
                ))
            } else {
                problem
            }
        })?;
        Ok(Completed { sidecar, cleanup })
    }

    fn require_client(&self) -> Result<PathBuf> {
        self.client()
            .context("The bundled Modal client is missing. Reopen the current Mac build.")
    }
}

fn run_command(
    command: &mut Command,
    modal: bool,
    label: &str,
    progress: &impl Fn(&str),
) -> Result<Option<String>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Start {label}"))?;
    let stdout = child.stdout.take().context("Read the OCR status")?;
    let mut cleanup = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let line = line.trim();
        if let Some(path) = line.strip_prefix("CORPUS_SEARCH_CLEANUP_PENDING ") {
            if modal && valid_job_path(path) {
                cleanup = Some(path.to_owned());
            }
        }
        if let Some(page) = line.strip_prefix("CORPUS_SEARCH_PAGE ") {
            if !page.is_empty() && page.bytes().all(|c| c.is_ascii_digit() || c == b'/') {
                progress(&format!("{label} · Page {page}"));
            }
        }
    }
    if !child.wait()?.success() {
        if let Some(path) = cleanup {
            anyhow::bail!(
                "The Modal job failed. A temporary upload may remain at {path} in your workspace."
            );
        }
        if modal {
            anyhow::bail!(
                "The Modal job failed. Check this workspace’s Modal logs before retrying."
            );
        }
        anyhow::bail!(
            "{label} could not finish this PDF. Check the selected language and OCR setup."
        );
    }
    Ok(cleanup)
}

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && fs::metadata(path).is_ok_and(|file| file.is_file() && file.mode() & 0o111 != 0)
}

fn is_client(path: &Path) -> bool {
    executable(path) && path.file_name().is_some_and(|name| name == "modal")
}

fn modal_command(client: &Path, config: &Path) -> Result<Command> {
    let directory = config
        .parent()
        .context("Find the private Modal settings folder")?;
    let mut command = Command::new(client);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("MODAL_") {
            command.env_remove(name);
        }
    }
    command
        .env("MODAL_CONFIG_PATH", config)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("COLUMNS", "240")
        .env("PYTHONUNBUFFERED", "1")
        .current_dir(directory)
        .stdin(Stdio::null());
    Ok(command)
}

fn verified_workspace(client: &Path, config: &Path) -> Result<Workspace> {
    ensure!(config.is_file(), "Connect your Modal workspace first.");
    let output = modal_command(client, config)?
        .args(["token", "info"])
        .output()
        .context("Verify the Modal workspace")?;
    ensure!(
        output.status.success(),
        "Could not verify the Modal workspace. Reconnect Modal and try again."
    );
    parse_workspace(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_workspace(output: &str) -> Result<Workspace> {
    let (name, id) = output
        .lines()
        .find_map(|line| {
            let value = line.trim().strip_prefix("Workspace:")?.trim();
            let (name, id) = value.strip_suffix(')')?.rsplit_once(" (")?;
            let suffix = id.strip_prefix("ac-")?;
            (!name.is_empty()
                && !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
            .then_some((name, id))
        })
        .context(
            "Modal did not return a verified workspace. Update your Modal CLI or reconnect.",
        )?;
    Ok(Workspace {
        name: name.to_owned(),
        id: id.to_owned(),
    })
}

fn valid_job_path(path: &str) -> bool {
    path.strip_prefix("jobs/")
        .and_then(|path| path.strip_suffix(".pdf"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
}

pub fn file_revision(path: &Path) -> Result<String> {
    Ok(revision(&fs::metadata(path)?))
}

pub(crate) fn revision(file: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        file.dev(),
        file.ino(),
        file.size(),
        file.mtime(),
        file.mtime_nsec(),
        file.ctime(),
        file.ctime_nsec()
    )
}

fn ensure_scan_unchanged(path: &Path, expected: &str) -> Result<()> {
    ensure!(
        file_revision(path)? == expected,
        "The PDF changed. Refresh the index and review the job again."
    );
    Ok(())
}

pub fn ensure_no_sidecar(pdf: &Path) -> Result<()> {
    let parent = pdf.parent().context("Find the PDF folder")?;
    for entry in fs::read_dir(parent)? {
        let path = entry?.path();
        ensure!(
            crate::extension(&path) != "txt" || path.file_stem() != pdf.file_stem(),
            "A companion TXT already exists. Refresh the index to use it."
        );
    }
    Ok(())
}

pub fn publish_result(pdf: &Path, text: &str, pages: u32) -> Result<PathBuf> {
    let matches = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("---Page "));
    ensure!(
        matches
            .map(|marker| marker
                .strip_suffix("---")
                .and_then(|n| n.parse::<u32>().ok()))
            .eq((1..=pages).map(Some)),
        "Yigdzin did not return a complete set of pages."
    );
    ensure!(
        text.lines().any(|line| {
            !line.trim().starts_with("---Page ") && line.chars().any(char::is_alphanumeric)
        }),
        "Yigdzin returned no searchable text."
    );

    ensure_no_sidecar(pdf)?;
    let output = pdf.with_extension("txt");
    let mut staged = tempfile::NamedTempFile::new_in(pdf.parent().context("Find the PDF folder")?)?;
    staged.write_all(text.as_bytes())?;
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(&output)
        .context("Save the companion TXT without replacing an existing file")?;
    Ok(output)
}
