mod bridge;
pub mod ocr;

use anyhow::{Context, Result, bail, ensure};
use bridge::Bridge;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tantivy::collector::{DocSetCollector, TopDocs};
use tantivy::query::{AllQuery, BooleanQuery, Occur, PhraseQuery, Query, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, STORED, STRING, Schema, TEXT, Value};
use tantivy::tokenizer::{PreTokenizedString, Token};
use tantivy::{DocAddress, Index, IndexReader, ReloadPolicy, TantivyDocument, Term};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;
use walkdir::WalkDir;

const FORMATS: [&str; 7] = ["pdf", "txt", "epub", "doc", "docx", "xls", "xlsx"];
const WRITER_MEMORY: usize = 64_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corpus {
    Literature,
    Project,
    Wylie,
    Mixed,
}

impl Corpus {
    fn key(self) -> &'static str {
        match self {
            Self::Literature => "literature",
            Self::Project | Self::Wylie => "project",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub path: PathBuf,
    pub corpus: Corpus,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    Exact,
    Flexible,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Report {
    pub indexed: usize,
    pub literature: usize,
    pub project: usize,
    pub needs_ocr: Vec<PathBuf>,
    pub skipped: Vec<String>,
    #[serde(default)]
    pub unavailable_folders: Vec<PathBuf>,
}

#[derive(Serialize)]
pub struct SearchResults {
    pub literature: Vec<ResultDocument>,
    pub project: Vec<ResultDocument>,
}

#[derive(Serialize)]
pub struct ResultDocument {
    pub title: String,
    pub path: PathBuf,
    pub script: Corpus,
    pub score: f32,
    pub hits: Vec<Hit>,
}

#[derive(Serialize)]
pub struct Hit {
    pub location: String,
    pub page: Option<u32>,
    pub start: usize,
    pub end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub before: String,
    pub matched: String,
    pub after: String,
}

#[derive(Debug)]
pub struct StalePage;

impl std::fmt::Display for StalePage {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("The source changed after indexing. Refresh the index in Manage folders.")
    }
}

impl std::error::Error for StalePage {}

fn page_fingerprint(text: &str) -> String {
    // Both sides are computed by this process, including for previously indexed pages.
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn verify_page(source: Option<&str>, fingerprint: &str) -> Result<()> {
    if source.is_some_and(|text| page_fingerprint(text) == fingerprint) {
        Ok(())
    } else {
        Err(StalePage.into())
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Analyzed {
    term: String,
    start: usize,
    end: usize,
}

#[derive(Deserialize)]
struct QueryAnalysis {
    tokens: Vec<Analyzed>,
    alternate: String,
}

#[derive(Deserialize)]
struct Extraction {
    sections: Vec<Section>,
    tibetan: bool,
    warnings: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Section {
    location: String,
    text: String,
    #[serde(default)]
    tokens: Vec<Analyzed>,
}

#[derive(Serialize, Deserialize)]
struct Contents {
    path: PathBuf,
    corpus: Corpus,
    sections: Vec<Section>,
}

pub struct PendingIndex {
    writer: tantivy::IndexWriter,
    pub report: Report,
    pub catalog: FileCatalog,
}

pub type FileCatalog = BTreeMap<PathBuf, IndexedFile>;

#[derive(Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    signature: u64,
    corpus: Option<Corpus>,
    needs_ocr: bool,
    messages: Vec<String>,
}

impl IndexedFile {
    fn add_to_report(&self, path: &Path, report: &mut Report) {
        if let Some(corpus) = self.corpus {
            report.indexed += 1;
            if corpus == Corpus::Literature {
                report.literature += 1;
            } else {
                report.project += 1;
            }
        }
        if self.needs_ocr {
            report.needs_ocr.push(path.to_owned());
        }
        report.skipped.extend(
            self.messages
                .iter()
                .map(|message| format!("{} · {message}", path.display())),
        );
    }
}

#[derive(Hash)]
struct ScannedFile {
    depth: usize,
    corpus: Corpus,
    revision: Option<String>,
}

pub struct FolderScan {
    files: BTreeMap<PathBuf, ScannedFile>,
    report: Report,
}

impl FolderScan {
    pub fn read(folders: &[Folder], saved: &[Folder]) -> Result<Self> {
        let mut report = Report::default();
        let mut files = BTreeMap::<PathBuf, ScannedFile>::new();
        for folder in folders {
            let path = match folder.path.canonicalize().and_then(|path| {
                if fs::metadata(&path)?.is_dir() {
                    Ok(path)
                } else {
                    Err(std::io::ErrorKind::NotADirectory.into())
                }
            }) {
                Ok(path) => path,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) && saved.iter().any(|saved| saved.path == folder.path) =>
                {
                    report.unavailable_folders.push(folder.path.clone());
                    continue;
                }
                Err(error) => bail!("Folder unavailable: {} · {error}", folder.path.display()),
            };
            let depth = path.components().count();
            for entry in WalkDir::new(&path).into_iter().filter_entry(include_source) {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        report.skipped.push(error.to_string());
                        continue;
                    }
                };
                if !entry.file_type().is_file()
                    || !FORMATS.contains(&extension(entry.path()).as_str())
                {
                    continue;
                }
                let location = entry.into_path();
                let item = files
                    .entry(location.clone())
                    .or_insert_with(|| ScannedFile {
                        depth,
                        corpus: folder.corpus,
                        revision: ocr::file_revision(&location).ok(),
                    });
                if depth > item.depth {
                    item.depth = depth;
                    item.corpus = folder.corpus;
                }
            }
        }
        report.skipped.sort_unstable();
        Ok(Self { files, report })
    }

    pub fn stamp(&self) -> u64 {
        let mut stamp = DefaultHasher::new();
        self.files.hash(&mut stamp);
        self.report.unavailable_folders.hash(&mut stamp);
        self.report.skipped.hash(&mut stamp);
        stamp.finish()
    }

    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.keys()
    }

    pub fn unavailable_count(&self) -> usize {
        self.report.unavailable_folders.len()
    }
}

fn include_source(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    let name = entry.file_name().to_string_lossy();
    if name.starts_with('.') || name.starts_with("~$") {
        return false;
    }
    if !entry.file_type().is_dir() {
        return true;
    }
    let path = entry.path();
    if extension(path) == "app" {
        return false;
    }
    match name.as_ref() {
        "bundle" => path.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("vendor")),
        "target" => !path.parent().is_some_and(|parent| {
            parent.join("Cargo.toml").is_file() || parent.join("pom.xml").is_file()
        }),
        _ => true,
    }
}

#[derive(Serialize)]
pub struct OcrPreviewPage {
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

pub struct Search {
    index: Index,
    reader: IndexReader,
    literature: Field,
    project: Field,
    collection: Field,
    contents: Field,
    bridge: Mutex<Bridge>,
    query_bridge: Mutex<Option<Bridge>>,
    ocr_pdfs: PathBuf,
    index_created: Option<SystemTime>,
}

impl Search {
    pub fn open(path: PathBuf) -> Result<Self> {
        fs::create_dir_all(&path)?;
        let mut schema = Schema::builder();
        let literature = schema.add_text_field("literature", TEXT);
        let project = schema.add_text_field("project", TEXT);
        let collection = schema.add_text_field("collection", STRING);
        let contents = schema.add_text_field("contents", STORED);
        let index = Index::open_or_create(
            tantivy::directory::MmapDirectory::open(&path)?,
            schema.build(),
        )?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let bridge = Mutex::new(Bridge::start()?);
        Ok(Self {
            index,
            reader,
            literature,
            project,
            collection,
            contents,
            bridge,
            query_bridge: Mutex::new(None),
            ocr_pdfs: path.with_file_name(".searchable-pdfs"),
            index_created: fs::metadata(&path)
                .and_then(|metadata| metadata.created())
                .ok(),
        })
    }

    fn request<T: serde::de::DeserializeOwned>(&self, message: serde_json::Value) -> Result<T> {
        self.bridge
            .lock()
            .map_err(|_| anyhow::anyhow!("BDRC helper lock"))?
            .request(message)
    }

    pub fn committed_payload(&self) -> Result<Option<String>> {
        Ok(self.index.load_metas()?.payload)
    }

    pub fn has_documents(&self) -> bool {
        self.reader.searcher().num_docs() > 0
    }

    pub fn save_payload(&self, payload: &str) -> Result<()> {
        let mut writer = self
            .index
            .writer_with_num_threads::<TantivyDocument>(2, WRITER_MEMORY)?;
        let mut commit = writer.prepare_commit()?;
        commit.set_payload(payload);
        commit.commit()?;
        Ok(())
    }

    pub fn commit_index(&self, pending: PendingIndex, payload: Option<&str>) -> Result<Report> {
        let PendingIndex {
            mut writer, report, ..
        } = pending;
        let mut commit = writer.prepare_commit()?;
        if let Some(payload) = payload {
            commit.set_payload(payload);
        }
        commit.commit()?;
        self.reader.reload()?;
        Ok(report)
    }

    pub fn rebuild(
        &self,
        folders: &[Folder],
        overrides: &BTreeMap<PathBuf, Corpus>,
        progress: impl Fn(&str),
    ) -> Result<Report> {
        self.commit_index(self.stage_index(folders, overrides, progress)?, None)
    }

    pub fn stage_index(
        &self,
        folders: &[Folder],
        overrides: &BTreeMap<PathBuf, Corpus>,
        progress: impl Fn(&str),
    ) -> Result<PendingIndex> {
        self.stage_scan(FolderScan::read(folders, &[])?, overrides, progress)
    }

    pub fn stage_scan(
        &self,
        scan: FolderScan,
        overrides: &BTreeMap<PathBuf, Corpus>,
        progress: impl Fn(&str),
    ) -> Result<PendingIndex> {
        self.stage_update(scan, overrides, None, None, false, progress)
    }

    pub fn stage_update(
        &self,
        scan: FolderScan,
        overrides: &BTreeMap<PathBuf, Corpus>,
        previous: Option<&FileCatalog>,
        legacy_issues: Option<&[String]>,
        retry_errors: bool,
        progress: impl Fn(&str),
    ) -> Result<PendingIndex> {
        let FolderScan { files, mut report } = scan;
        let mut sidecars = HashMap::new();
        for file in files.keys().filter(|file| extension(file) == "txt") {
            sidecars.entry(file.with_extension("txt")).or_insert(file);
        }
        let paired: HashSet<_> = files
            .keys()
            .filter(|file| extension(file) == "pdf")
            .filter_map(|file| sidecars.get(&file.with_extension("txt")).copied())
            .collect();
        let writer = self.index.writer_with_num_threads(2, WRITER_MEMORY)?;
        let searcher = self.reader.searcher();
        let mut legacy = BTreeMap::new();
        if let Some(previous) = previous {
            for path in previous
                .keys()
                .filter(|path| !files.contains_key(*path) || paired.contains(*path))
            {
                writer.delete_term(self.source_term(path));
            }
        } else {
            if legacy_issues.is_some() && !files.is_empty() && searcher.num_docs() > 0 {
                progress("Reusing the saved search index…");
                #[derive(Deserialize)]
                struct SavedPath {
                    path: PathBuf,
                }
                for (segment, reader) in searcher.segment_readers().iter().enumerate() {
                    let store = reader.get_store_reader(1)?;
                    for id in reader.doc_ids_alive() {
                        let doc: TantivyDocument = store.get(id)?;
                        let raw = doc
                            .get_first(self.contents)
                            .and_then(|value| value.as_str())
                            .context("Indexed source text")?;
                        let path = serde_json::from_str::<SavedPath>(raw)?.path;
                        if files.contains_key(&path) && !paired.contains(&path) {
                            legacy
                                .entry(path)
                                .or_insert_with(Vec::new)
                                .push(DocAddress::new(segment as u32, id));
                        }
                    }
                }
            }
            writer.delete_all_documents()?;
        }

        let mut catalog = FileCatalog::new();
        let mut to_extract = Vec::new();
        for (file, scanned) in files.iter().filter(|(file, _)| !paired.contains(*file)) {
            let pdf = extension(file) == "pdf";
            let sidecar = if pdf {
                sidecars.get(&file.with_extension("txt")).copied()
            } else {
                None
            };
            let corpus = overrides.get(file).copied().unwrap_or(scanned.corpus);
            let source = if pdf {
                self.preview_pdf(file)
            } else {
                file.clone()
            };
            let companion = sidecar.map(|path| (path, &files[path].revision));
            let managed = (source != *file).then(|| ocr::file_revision(&source).ok());
            let mut signature = DefaultHasher::new();
            (&scanned.revision, corpus, &source, companion, &managed).hash(&mut signature);
            let signature = signature.finish();
            let old = previous.and_then(|catalog| catalog.get(file));
            if let Some(old) = old {
                if old.signature == signature
                    && scanned.revision.is_some()
                    && !(retry_errors && old.corpus.is_none() && !old.needs_ocr)
                {
                    catalog.insert(file.clone(), old.clone());
                    continue;
                }
                writer.delete_term(self.source_term(file));
            }

            if let Some(addresses) = legacy.remove(file) {
                let issue_prefix = format!("{} ·", file.display());
                if !legacy_issues
                    .unwrap_or_default()
                    .iter()
                    .any(|issue| issue.starts_with(&issue_prefix))
                    && self.predates_index(file)
                    && self.predates_index(&source)
                    && sidecar.is_none_or(|path| self.predates_index(path))
                {
                    let mut sections = Vec::new();
                    let mut indexed = None;
                    for address in addresses {
                        let doc: TantivyDocument = searcher.doc(address)?;
                        let raw = doc
                            .get_first(self.contents)
                            .and_then(|value| value.as_str())
                            .context("Indexed source text")?;
                        let saved: Contents = serde_json::from_str(raw)?;
                        indexed = Some(saved.corpus);
                        sections.extend(saved.sections);
                    }
                    if let Some(indexed) =
                        indexed.filter(|indexed| corpus == Corpus::Mixed || corpus == *indexed)
                    {
                        if sidecar.is_some()
                            || !sections
                                .iter()
                                .any(|section| section.location.starts_with("OCR"))
                        {
                            self.add_sections(&writer, file, indexed, sections)?;
                            catalog.insert(
                                file.clone(),
                                IndexedFile {
                                    signature,
                                    corpus: Some(indexed),
                                    needs_ocr: false,
                                    messages: vec![],
                                },
                            );
                            continue;
                        }
                    }
                }
            }

            to_extract.push((file, source, sidecar, corpus, signature));
        }

        let total = to_extract.len();
        for (i, (file, source, sidecar, corpus, signature)) in to_extract.into_iter().enumerate() {
            progress(&format!("Indexing {} / {total} · {}", i + 1, title(file)));
            let item = self.extract_file(&writer, file, &source, sidecar, corpus, signature)?;
            catalog.insert(file.clone(), item);
        }
        for (file, item) in &catalog {
            item.add_to_report(file, &mut report);
        }
        Ok(PendingIndex {
            writer,
            report,
            catalog,
        })
    }

    fn source_term(&self, path: &Path) -> Term {
        // The collection field already accepts exact terms and multiple values.
        Term::from_field_text(self.collection, &format!("source:{}", path.display()))
    }

    fn predates_index(&self, path: &Path) -> bool {
        self.index_created.is_some_and(|created| {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.modified().is_ok_and(|time| time < created)
                    && u64::try_from(metadata.ctime()).is_ok_and(|seconds| {
                        SystemTime::UNIX_EPOCH
                            + Duration::new(seconds, metadata.ctime_nsec() as u32)
                            < created
                    })
            })
        })
    }

    fn extract_file(
        &self,
        writer: &tantivy::IndexWriter,
        file: &Path,
        source: &Path,
        sidecar: Option<&PathBuf>,
        mut corpus: Corpus,
        signature: u64,
    ) -> Result<IndexedFile> {
        let script = match corpus {
            Corpus::Literature => None,
            Corpus::Project => Some("unicode"),
            Corpus::Wylie => Some("wylie"),
            Corpus::Mixed => Some("mixed"),
        };
        let mut item = IndexedFile {
            signature,
            corpus: None,
            needs_ocr: false,
            messages: Vec::new(),
        };
        let Extraction {
            mut sections,
            tibetan,
            warnings,
        } = match self.request(json!({
            "action": "extract", "path": source, "sidecar": sidecar, "script": script
        })) {
            Ok(extraction) => extraction,
            Err(error) => {
                item.messages.push(format!("{error:#}"));
                return Ok(item);
            }
        };
        item.messages = warnings;
        if corpus == Corpus::Mixed {
            corpus = if tibetan {
                Corpus::Project
            } else {
                Corpus::Literature
            };
        }
        sections.retain(|section| !section.text.trim().is_empty());
        if sections.is_empty() {
            if extension(file) == "pdf" && sidecar.is_none() {
                item.needs_ocr = true;
            } else {
                item.messages.push("No searchable text".to_owned());
            }
        } else {
            self.add_sections(writer, file, corpus, sections)?;
            item.corpus = Some(corpus);
        }
        Ok(item)
    }

    fn add_sections(
        &self,
        writer: &tantivy::IndexWriter,
        file: &Path,
        corpus: Corpus,
        sections: Vec<Section>,
    ) -> Result<()> {
        if corpus == Corpus::Literature {
            let mut body = String::new();
            let mut tokens = Vec::new();
            let mut position = 0;
            for section in &sections {
                for word in general_tokens(&section.text) {
                    tokens.push(token(word, position, body.len()));
                    position += 1;
                }
                position += 1; // Phrase matches cannot cross page or cell boundaries.
                body.push_str(&section.text);
                body.push('\n');
            }
            self.add(
                writer,
                self.literature,
                body,
                tokens,
                file,
                corpus,
                sections,
            )?;
        } else {
            for section in sections {
                let tokens = section
                    .tokens
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, item)| token(item, i, 0))
                    .collect();
                self.add(
                    writer,
                    self.project,
                    section.text.clone(),
                    tokens,
                    file,
                    corpus,
                    vec![section],
                )?;
            }
        }
        Ok(())
    }

    fn add(
        &self,
        writer: &tantivy::IndexWriter,
        field: Field,
        text: String,
        tokens: Vec<Token>,
        file: &Path,
        corpus: Corpus,
        sections: Vec<Section>,
    ) -> Result<()> {
        let mut doc = TantivyDocument::default();
        doc.add_text(self.collection, corpus.key());
        doc.add_text(self.collection, format!("source:{}", file.display()));
        doc.add_pre_tokenized_text(field, PreTokenizedString { text, tokens });
        doc.add_text(
            self.contents,
            serde_json::to_string(&Contents {
                path: file.to_owned(),
                corpus,
                sections,
            })?,
        );
        writer.add_document(doc)?;
        Ok(())
    }

    pub fn find(&self, query: &str, mode: MatchMode) -> Result<SearchResults> {
        ensure!(
            query.len() <= 512,
            "Search phrases are limited to 512 bytes."
        );
        let mut result = SearchResults {
            literature: vec![],
            project: vec![],
        };
        if query.trim().is_empty() {
            return Ok(result);
        }
        let mut literature = vec![general_tokens(query)];
        let unicode = query.chars().any(|c| matches!(c as u32, 0x0F00..=0x0FFF));
        let script = if unicode { "unicode" } else { "auto_wylie" };
        let analysis: QueryAnalysis = {
            let mut slot = self
                .query_bridge
                .lock()
                .map_err(|_| anyhow::anyhow!("BDRC query helper lock"))?;
            if slot.is_none() {
                *slot = Some(Bridge::start()?);
            }
            slot.as_mut()
                .expect("query helper initialized")
                .request(json!({"action": "analyze", "text": query, "script": script}))?
        };
        let alternate = if unicode {
            analysis.alternate.trim()
        } else {
            analysis.alternate.trim().trim_end_matches('་')
        };
        let project_tokens = [analysis.tokens];
        let searcher = self.reader.searcher();
        result.project = self.matches(
            &searcher,
            self.project,
            Corpus::Project,
            query,
            alternate,
            mode,
            &project_tokens,
        )?;
        if !alternate.is_empty() {
            literature.push(general_tokens(alternate));
        }
        result.literature = self.matches(
            &searcher,
            self.literature,
            Corpus::Literature,
            query,
            alternate,
            mode,
            &literature,
        )?;
        Ok(result)
    }

    fn matches(
        &self,
        searcher: &tantivy::Searcher,
        field: Field,
        scope: Corpus,
        literal: &str,
        alternate: &str,
        mode: MatchMode,
        query_tokens: &[Vec<Analyzed>],
    ) -> Result<Vec<ResultDocument>> {
        if searcher.num_docs() == 0 {
            return Ok(vec![]);
        }
        let mut phrases = query_tokens
            .iter()
            .filter(|tokens| !tokens.is_empty())
            .map(|tokens| {
                tokens
                    .iter()
                    .map(|token| token.term.as_str())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        phrases.sort_unstable();
        phrases.dedup();
        let filter = TermQuery::new(
            Term::from_field_text(self.collection, scope.key()),
            IndexRecordOption::Basic,
        );
        let make_query = |words: &[&str]| -> Box<dyn Query> {
            if let [only] = words {
                Box::new(TermQuery::new(
                    Term::from_field_text(field, only),
                    IndexRecordOption::WithFreqs,
                ))
            } else {
                Box::new(PhraseQuery::new(
                    words
                        .iter()
                        .map(|word| Term::from_field_text(field, word))
                        .collect(),
                ))
            }
        };
        let content: Box<dyn Query> = match (mode, phrases.as_slice()) {
            (MatchMode::Exact, _) => Box::new(AllQuery), // Check exact substrings in the source text.
            (_, []) => return Ok(vec![]),
            (_, [only]) => make_query(only),
            _ => Box::new(BooleanQuery::new(
                phrases
                    .iter()
                    .map(|words| (Occur::Should, make_query(words)))
                    .collect(),
            )),
        };
        let query = BooleanQuery::new(vec![
            (Occur::Must, content),
            (Occur::Must, Box::new(filter)),
        ]);
        let mut addresses = if mode == MatchMode::Exact {
            searcher
                .search(&query, &DocSetCollector)?
                .into_iter()
                .map(|address| (0.0, address))
                .collect::<Vec<_>>()
        } else {
            searcher.search(
                &query,
                &TopDocs::with_limit(searcher.num_docs() as usize).order_by_score(),
            )?
        };
        addresses.sort_unstable_by_key(|(_, address)| (address.segment_ord, address.doc_id));
        let exact = (mode == MatchMode::Exact)
            .then(|| ExactPhrase::new(literal, alternate))
            .transpose()?;
        let matching = addresses
            .par_chunks(24)
            .map(|chunk| {
                let mut found = Vec::new();
                for &(score, address) in chunk {
                    if let Some((path, corpus, hits)) =
                        self.document_hits(searcher, address, &phrases, exact.as_ref())?
                    {
                        found.push((score, path, corpus, hits));
                    }
                }
                Ok::<_, anyhow::Error>(found)
            })
            .collect::<Result<Vec<_>>>()?;
        let mut grouped = BTreeMap::new();
        for (score, path, corpus, hits) in matching.into_iter().flatten() {
            let name = title(&path);
            let result = grouped
                .entry(path.clone())
                .or_insert_with(|| ResultDocument {
                    title: name,
                    path,
                    score,
                    script: corpus,
                    hits: Vec::new(),
                });
            result.score = result.score.max(score);
            result.hits.extend(hits);
        }
        let mut results: Vec<_> = grouped.into_values().collect();
        for document in &mut results {
            document.hits.sort_by_key(|hit| hit.page.unwrap_or(0));
            if mode == MatchMode::Exact {
                document.score = (document.hits.len() as f32).ln_1p();
            }
        }
        results.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.title.cmp(&b.title))
        });
        Ok(results)
    }

    fn document_hits(
        &self,
        searcher: &tantivy::Searcher,
        address: DocAddress,
        phrases: &[Vec<&str>],
        exact: Option<&ExactPhrase>,
    ) -> Result<Option<(PathBuf, Corpus, Vec<Hit>)>> {
        let doc: TantivyDocument = searcher.doc(address)?;
        let raw = doc
            .get_first(self.contents)
            .and_then(|value| value.as_str())
            .context("Indexed source text")?;
        if exact.is_some_and(|phrase| !phrase.encoded.iter().any(|needle| raw.contains(needle))) {
            return Ok(None);
        }
        let Contents {
            path,
            corpus,
            sections,
        } = serde_json::from_str(raw)?;
        let mut hits = Vec::new();
        for section in sections {
            let spans = if let Some(phrase) = exact {
                phrase.spans(&section.text)
            } else if corpus == Corpus::Literature {
                literature_spans(&section.text, phrases)
            } else {
                let mut spans: Vec<_> = phrases
                    .iter()
                    .flat_map(|words| phrase_spans(&section.text, &section.tokens, words, corpus))
                    .collect();
                spans.sort_unstable();
                spans.dedup();
                spans
            };
            if spans.is_empty() {
                continue;
            }
            let page = page_number(&section.location);
            let fingerprint = page.map(|_| page_fingerprint(&section.text));
            hits.extend(
                spans
                    .into_iter()
                    .map(|(start, end)| hit(&section, start, end, page, fingerprint.clone())),
            );
        }
        Ok((!hits.is_empty()).then_some((path, corpus, hits)))
    }

    pub fn dictionary_wylie(&self, text: &str) -> Result<String> {
        if text.chars().any(|c| matches!(c as u32, 0x0F00..=0x0FFF)) {
            self.request(json!({"action": "to_wylie", "text": text}))
        } else {
            Ok(text.to_owned())
        }
    }

    pub fn dictionary_unicode(&self, entries: &[(&str, &str)]) -> Result<Vec<(String, String)>> {
        self.request(json!({"action": "dictionary_unicode", "entries": entries}))
    }

    pub fn ocr_scan_pages(&self, path: &Path) -> Result<u32> {
        ensure!(extension(path) == "pdf", "Choose a PDF from Needs OCR.");
        self.request(json!({"action": "ocr_scan", "path": path}))
    }

    fn layered_path(&self, revision: &str) -> PathBuf {
        self.ocr_pdfs
            .join(format!("{}.pdf", revision.replace(':', "-")))
    }

    pub fn preview_pdf(&self, source: &Path) -> PathBuf {
        if let Ok(revision) = ocr::file_revision(source) {
            let layered = self.layered_path(&revision);
            if layered.is_file() {
                return layered;
            }
        }
        source.to_owned()
    }

    pub fn save_ocr_layer(
        &self,
        scan: &Path,
        revision: &str,
        layout: &Path,
        pages: u32,
    ) -> Result<()> {
        ensure!(
            ocr::file_revision(scan)? == revision,
            "The PDF changed while OCR was running."
        );
        ocr::ensure_no_sidecar(scan)?;
        let output = self.layered_path(revision);
        ensure!(
            !output.exists(),
            "A searchable copy already exists. Refresh the index to use it."
        );
        let mut directory = fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        directory
            .mode(0o700)
            .recursive(true)
            .create(&self.ocr_pdfs)?;
        let staged = tempfile::NamedTempFile::new_in(&self.ocr_pdfs)?;
        let _: u32 = self.request(json!({
            "action": "ocr_layer", "path": scan, "layout": layout, "page": pages, "output": staged.path()
        }))?;
        ensure!(
            ocr::file_revision(scan)? == revision,
            "The PDF changed while adding its text layer."
        );
        ocr::ensure_no_sidecar(scan)?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(output)?;
        Ok(())
    }

    pub fn ocr_companion(&self, path: &Path) -> Result<PathBuf> {
        let parent = path.parent().context("Find the PDF folder")?;
        let mut companion = None;
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let sibling = entry.path();
            if extension(&sibling) == "txt"
                && sibling.file_stem() == path.file_stem()
                && entry.file_type()?.is_file()
                && companion.as_ref().is_none_or(|current| &sibling < current)
            {
                companion = Some(sibling);
            }
        }
        companion.context("The companion OCR text is unavailable.")
    }

    pub fn live_ocr_page(
        &self,
        path: &Path,
        page: u32,
        known_revision: Option<&str>,
    ) -> Result<OcrPreviewPage> {
        ensure!(
            page > 0 && extension(path) == "pdf",
            "Select an OCR page first."
        );
        let sidecar = self.ocr_companion(path)?;
        let revision = ocr::file_revision(&sidecar)?;
        if known_revision == Some(&revision) {
            return Ok(OcrPreviewPage {
                revision,
                text: None,
                fingerprint: None,
            });
        }
        let text: String = self.request(json!({
            "action": "ocr_sidecar_page", "path": sidecar, "page": page
        }))?;
        ensure!(
            ocr::file_revision(&sidecar)? == revision,
            "The OCR text is still being saved."
        );
        let fingerprint = page_fingerprint(&text);
        Ok(OcrPreviewPage {
            revision,
            text: Some(text),
            fingerprint: Some(fingerprint),
        })
    }

    pub fn ocr_page(&self, path: &Path, page: u32, fingerprint: &str) -> Result<String> {
        ensure!(
            page > 0 && extension(path) == "pdf",
            "Select a PDF page first."
        );
        let source: String =
            self.request(json!({"action": "ocr_page", "path": path, "page": page}))?;
        verify_page(Some(&source), fingerprint)?;
        Ok(source)
    }

    pub fn pdf_hit(
        &self,
        path: &Path,
        page: u32,
        start: usize,
        text: &str,
        fingerprint: &str,
    ) -> Result<Vec<[f64; 4]>> {
        ensure!(
            page > 0 && extension(path) == "pdf",
            "Select a PDF page first."
        );
        #[derive(Deserialize)]
        struct Geometry {
            bounds: Vec<[f64; 4]>,
            source: Option<String>,
        }
        let path = self.preview_pdf(path);
        let geometry: Geometry = self.request(
            json!({"action": "pdf_hit", "path": path, "page": page, "start": start, "text": text}),
        )?;
        let source = geometry.source.as_deref();
        verify_page(source, fingerprint)?;
        if !source
            .and_then(|page| page.get(start..))
            .is_some_and(|tail| tail.starts_with(text))
        {
            return Err(StalePage.into());
        }
        Ok(geometry.bounds)
    }

    pub fn render_match(
        &self,
        path: &Path,
        page: u32,
        hit: Option<(usize, &str, &str)>,
    ) -> Result<(Vec<u8>, Option<f32>)> {
        ensure!(
            page > 0 && extension(path) == "pdf",
            "Select a PDF page first."
        );
        #[derive(Deserialize)]
        struct Rendered {
            top: Option<f32>,
            source: Option<String>,
        }
        let output = std::env::temp_dir().join(format!("corpus-page-{}.png", Uuid::new_v4()));
        let path = self.preview_pdf(path);
        let mut request = json!({"action": "render", "path": path, "page": page, "output": output});
        if let Some((start, text, _)) = hit {
            request["start"] = json!(start);
            request["text"] = json!(text);
        }
        let result = self.request::<Rendered>(request).and_then(|rendered| {
            if let Some((start, text, fingerprint)) = hit {
                let source = rendered.source.as_deref();
                verify_page(source, fingerprint)?;
                if !source
                    .and_then(|page| page.get(start..))
                    .is_some_and(|tail| tail.starts_with(text))
                {
                    return Err(StalePage.into());
                }
            }
            Ok((fs::read(&output)?, rendered.top))
        });
        let _ = fs::remove_file(output);
        result
    }
}

pub fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn title(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn token(item: Analyzed, position: usize, base: usize) -> Token {
    Token {
        offset_from: base + item.start,
        offset_to: base + item.end,
        position,
        text: item.term,
        position_length: 1,
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF |
        0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x323AF)
}

fn literature_spans<'a>(text: &'a str, phrases: &[Vec<&str>]) -> Vec<(usize, usize)> {
    let longest = phrases.iter().map(Vec::len).max().unwrap_or(0);
    if longest == 0 {
        return vec![];
    }
    let mut spans = Vec::new();
    let mut recent = VecDeque::<(usize, &str)>::with_capacity(longest);
    let mut push = |offset, word: &'a str| {
        if recent.len() == longest {
            recent.pop_front();
        }
        recent.push_back((offset, word));
        for phrase in phrases {
            if recent.len() >= phrase.len()
                && recent
                    .iter()
                    .rev()
                    .zip(phrase.iter().rev())
                    .all(|((_, source), query)| {
                        if source.is_ascii() {
                            source.eq_ignore_ascii_case(query)
                        } else {
                            source.nfkc().flat_map(char::to_lowercase).eq(query.chars())
                        }
                    })
            {
                spans.push((recent[recent.len() - phrase.len()].0, offset + word.len()));
            }
        }
    };
    for (offset, word) in text.unicode_word_indices() {
        if !word.is_ascii() && word.chars().all(is_cjk) {
            for (relative, c) in word.char_indices() {
                push(offset + relative, &word[relative..relative + c.len_utf8()]);
            }
        } else {
            push(offset, word);
        }
    }
    spans.sort_unstable();
    spans.dedup();
    spans
}

fn general_tokens(text: &str) -> Vec<Analyzed> {
    let mut result = Vec::new();
    for (offset, word) in text.unicode_word_indices() {
        if !word.is_ascii() && word.chars().all(is_cjk) {
            for (relative, c) in word.char_indices() {
                result.push(Analyzed {
                    term: c.to_string().nfkc().flat_map(char::to_lowercase).collect(),
                    start: offset + relative,
                    end: offset + relative + c.len_utf8(),
                });
            }
        } else {
            result.push(Analyzed {
                term: word.nfkc().flat_map(char::to_lowercase).collect(),
                start: offset,
                end: offset + word.len(),
            });
        }
    }
    result
}

struct ExactPhrase {
    forms: Vec<String>,
    encoded: Vec<String>,
    paired: bool,
}

impl ExactPhrase {
    fn new(literal: &str, alternate: &str) -> Result<Self> {
        let paired = !alternate.is_empty();
        let mut forms = Vec::new();
        if paired {
            for form in [literal, alternate] {
                let form = form.trim().trim_end_matches(['་', '༌']);
                if form.is_empty() {
                    continue;
                }
                let wylie_apostrophes = form.replace('’', "'");
                forms.push(wylie_apostrophes.replace('\'', "’"));
                forms.push(wylie_apostrophes);
            }
            forms.sort_unstable();
            forms.dedup();
        }
        if forms.is_empty() {
            forms.push(literal.to_owned());
        }
        let encoded = forms
            .iter()
            .map(|value| {
                serde_json::to_string(value).map(|quoted| quoted[1..quoted.len() - 1].to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            forms,
            encoded,
            paired,
        })
    }

    fn spans(&self, text: &str) -> Vec<(usize, usize)> {
        let in_word =
            |c: char| c.is_alphanumeric() || matches!(c, '\u{0f71}'..='\u{0fbc}' | '\'' | '’');
        let mut spans = Vec::new();
        for form in &self.forms {
            let needs_left_boundary = self.paired && form.chars().next().is_some_and(in_word);
            let needs_right_boundary = self.paired && form.chars().next_back().is_some_and(in_word);
            for (start, found) in text.match_indices(form) {
                let end = start + found.len();
                if (!needs_left_boundary || !text[..start].chars().next_back().is_some_and(in_word))
                    && (!needs_right_boundary || !text[end..].chars().next().is_some_and(in_word))
                {
                    spans.push((start, end));
                }
            }
        }
        spans.sort_unstable();
        spans.dedup();
        spans
    }
}

fn phrase_spans(
    text: &str,
    tokens: &[Analyzed],
    words: &[&str],
    corpus: Corpus,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for group in tokens.windows(words.len()) {
        if !group
            .iter()
            .zip(words)
            .all(|(item, term)| item.term == *term)
        {
            continue;
        }
        if corpus != Corpus::Literature
            && group.windows(2).any(|pair| {
                pair[0].end < pair[1].start
                    && text[pair[0].end..pair[1].start].chars().any(|c| {
                        !c.is_whitespace() && !(corpus == Corpus::Project && matches!(c, '་' | '༌'))
                    })
            })
        {
            continue;
        }
        let start = group[0].start;
        let end = group[group.len() - 1].end;
        if start < end
            && text.is_char_boundary(start)
            && text.is_char_boundary(end)
            && spans.last() != Some(&(start, end))
        {
            spans.push((start, end));
        }
    }
    spans
}

fn page_number(location: &str) -> Option<u32> {
    location
        .strip_prefix("OCR · ")
        .unwrap_or(location)
        .strip_prefix("Page ")
        .and_then(|number| number.parse().ok())
}

fn hit(
    section: &Section,
    start: usize,
    end: usize,
    page: Option<u32>,
    fingerprint: Option<String>,
) -> Hit {
    let text = &section.text;
    let left = text[..start]
        .char_indices()
        .rev()
        .nth(110)
        .map_or(0, |(position, _)| position);
    let right = text[end..]
        .char_indices()
        .nth(145)
        .map_or(text.len(), |(position, _)| end + position);
    let location = if section.location == "Text" {
        format!(
            "Line {}",
            text[..start].bytes().filter(|b| *b == b'\n').count() + 1
        )
    } else {
        section.location.clone()
    };
    Hit {
        location,
        page,
        start,
        end,
        fingerprint,
        before: format!("{}{}", if left > 0 { "…" } else { "" }, &text[left..start]),
        matched: text[start..end].to_owned(),
        after: format!(
            "{}{}",
            &text[end..right],
            if right < text.len() { "…" } else { "" }
        ),
    }
}
