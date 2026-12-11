use anyhow::{Context, Result, ensure};
use corpus_search::Search;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::Path;
use std::process::Command;
use unicode_normalization::UnicodeNormalization;

#[derive(Default, Deserialize, Serialize)]
pub struct Lookup {
    pub source_count: usize,
    pub key: String,
    pub fallback: bool,
    pub entries: Vec<Entry>,
    pub more: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Entry {
    headword: String,
    definition: String,
    source: String,
    #[serde(default)]
    unicode: String,
    #[serde(default)]
    unicode_definition: String,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Smart,
    #[default]
    Exact,
    Prefix,
}

const RESULT_LIMIT: usize = 180;

fn sql_text(text: &str) -> String {
    // A SQLite hex literal keeps dictionary text out of the SQL grammar.
    let mut bytes = String::new();
    for byte in text.bytes() {
        write!(bytes, "{byte:02x}").expect("writing to a String");
    }
    format!("CAST(X'{bytes}' AS TEXT)")
}

pub fn lookup(path: &Path, search: &Search, query: &str, mode: Mode) -> Result<Lookup> {
    ensure!(query.chars().count() <= 256, "Enter up to 256 characters.");
    if !path.is_file() {
        return Ok(Lookup::default());
    }
    let raw = search.dictionary_wylie(query)?;
    let key = raw
        .trim_matches(|character: char| character.is_whitespace() || character == '/')
        .replace('’', "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect::<String>();
    let literal = sql_text(&key);
    let mut ctes = String::new();
    let mut selected = literal.clone();
    let mut continuations = String::new();
    let where_clause = if key.is_empty() {
        "0".to_owned()
    } else {
        match mode {
            Mode::Exact => format!("key = {literal}"),
            Mode::Prefix => format!("key >= {literal} AND key < {literal} || char(1114111)"),
            Mode::Smart => {
                let start = sql_text(&format!("{key} "));
                let expansions = format!("key >= {start} AND key < {start} || char(1114111)");
                let prefixes = std::iter::once(key.as_str())
                    .chain(key.rmatch_indices(' ').map(|(index, _)| &key[..index]))
                    .enumerate()
                    .map(|(rank, prefix)| format!("({}, {rank})", sql_text(prefix)))
                    .collect::<Vec<_>>()
                    .join(", ");
                ctes = format!(
                    "candidates(term, rank) AS (VALUES {prefixes}),
                    chosen AS (
                        SELECT term FROM candidates
                        WHERE EXISTS (SELECT 1 FROM entries WHERE key = candidates.term)
                           OR (rank = 0 AND EXISTS (SELECT 1 FROM entries WHERE {expansions}))
                        ORDER BY rank LIMIT 1
                    ),"
                );
                selected = format!("COALESCE((SELECT term FROM chosen), {literal})");
                continuations = format!(
                    "UNION ALL SELECT key, headword, definition, source FROM entries
                     WHERE (SELECT term FROM chosen) = {literal} AND {expansions}"
                );
                "key = (SELECT term FROM chosen)".to_owned()
            }
        }
    };
    let sql = format!(
        "WITH {ctes} matches AS (
            SELECT key, headword, definition, source FROM entries
            WHERE {where_clause}
            {continuations}
            ORDER BY key, source LIMIT {}
        )
        SELECT json_object('source_count', source_count, 'key', {selected},
            'fallback', json(CASE WHEN {selected} != {literal} THEN 'true' ELSE 'false' END),
            'more', json(CASE WHEN (SELECT COUNT(*) FROM matches) > {RESULT_LIMIT} THEN 'true' ELSE 'false' END),
            'entries', (SELECT json_group_array(json_object(
                'headword',headword,'definition',definition,'source',source
            )) FROM (SELECT * FROM matches LIMIT {RESULT_LIMIT})))
        FROM metadata LIMIT 1;",
        RESULT_LIMIT + 1
    );
    let response = Command::new("/usr/bin/sqlite3")
        .args(["-batch", "-readonly", "-init", "/dev/null", "-noheader"])
        .arg(path)
        .arg(sql)
        .output()
        .context("Open the offline Steinert index")?;
    ensure!(
        response.status.success(),
        "Offline dictionary query failed: {}",
        String::from_utf8_lossy(&response.stderr).trim()
    );
    let mut result: Lookup =
        serde_json::from_slice(&response.stdout).context("Read the offline dictionary results")?;
    if !result.entries.is_empty() {
        let terms: Vec<_> = result
            .entries
            .iter()
            .map(|entry| (entry.headword.as_str(), entry.definition.as_str()))
            .collect();
        let display = search.dictionary_unicode(&terms)?;
        ensure!(
            display.len() == result.entries.len(),
            "Read dictionary script conversion"
        );
        for (entry, (headword, definition)) in result.entries.iter_mut().zip(display) {
            entry.unicode = headword;
            entry.unicode_definition = definition;
        }
    }
    Ok(result)
}
