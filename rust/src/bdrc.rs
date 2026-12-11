use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Serialize)]
pub struct Excerpt {
    title: String,
    excerpt: String,
    instance: String,
    scope: String,
    volume: String,
    start: u64,
    keyword: String,
    scan: Option<String>,
}

pub fn lookup(keyword: &str) -> Result<Vec<Excerpt>> {
    ensure!(
        !keyword.is_empty() && keyword.chars().count() <= 256,
        "Select up to 256 characters for BDRC lookup."
    );
    // BDRC's public Library uses this query with its e-text filter.
    let query = json!({
        "size": 5,
        "_source": ["prefLabel_bo_x_ewts", "prefLabel_en", "scans_access", "etext_access", "type", "ric"],
        "query": {"function_score": {
            "script_score": {"script": {"id": "bdrc-score"}},
            "query": {"bool": {
                "filter": [{"bool": {"should": [{"term": {"etext_search": "true"}}]}}],
                "must": [{"multi_match": {
                    "type": "phrase",
                    "query": keyword,
                    "fields": [
                        "seriesName_bo_x_ewts^0.1", "seriesName_en^0.1", "authorshipStatement_bo_x_ewts^0.005",
                        "authorshipStatement_en^0.005", "publisherName_bo_x_ewts^0.01", "publisherLocation_bo_x_ewts^0.01",
                        "publisherName_en^0.01", "publisherLocation_en^0.01", "prefLabel_bo_x_ewts^1", "prefLabel_en^1",
                        "comment_bo_x_ewts^0.0001", "comment_en^0.0001", "altLabel_bo_x_ewts^0.6", "altLabel_en^0.6"
                    ]
                }}]
            }}
        }}
    });
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--max-time",
            "8",
            "--max-filesize",
            "2000000",
            "--header",
            "Content-Type: application/x-ndjson",
            "--header",
            "Origin: https://library.bdrc.io",
            "--data-binary",
            "@-",
            "https://autocomplete.bdrc.io/msearch",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let request = format!("{{\"index\":\"bdrc_prod\"}}\n{query}\n");
    let written = child
        .stdin
        .take()
        .context("BDRC request input")?
        .write_all(request.as_bytes());
    let response = child.wait_with_output()?;
    written?;
    ensure!(response.status.success(), "BDRC search is unavailable.");
    let parsed: Value = serde_json::from_slice(&response.stdout)?;
    let hits = parsed["responses"][0]["hits"]["hits"]
        .as_array()
        .context("BDRC did not return search results")?;
    Ok(hits
        .iter()
        .filter_map(|hit| excerpt(hit, keyword))
        .collect())
}

fn excerpt(hit: &Value, keyword: &str) -> Option<Excerpt> {
    let source = &hit["_source"];
    let etext = hit
        .pointer("/inner_hits/etext/hits/hits")?
        .as_array()?
        .first()?;
    let text_source = &etext["_source"];
    let chunk = etext
        .pointer("/inner_hits/chunks/hits/hits")?
        .as_array()?
        .first()?;
    let fragments = chunk["highlight"]
        .as_object()?
        .values()
        .next()?
        .as_array()?;
    let excerpt = fragments
        .iter()
        .filter_map(Value::as_str)
        .collect::<String>();
    if excerpt.is_empty() {
        return None;
    }
    let instance = resource(&text_source["etext_instance"], "IE")?;
    let scan = resource(&text_source["etext_pagination_in"], "W")
        .filter(|_| source["scans_access"].as_u64().unwrap_or(0) > 0);
    Some(Excerpt {
        title: source["prefLabel_bo_x_ewts"][0]
            .as_str()
            .or_else(|| source["prefLabel_en"][0].as_str())
            .unwrap_or(&instance)
            .to_owned(),
        excerpt,
        instance,
        scope: resource(&etext["_id"], "UT")?,
        volume: resource(&text_source["etext_vol"], "VE")?,
        start: chunk["_source"]["cstart"].as_u64()?.saturating_sub(1000),
        keyword: keyword.to_owned(),
        scan,
    })
}

fn resource(value: &Value, prefix: &str) -> Option<String> {
    let id = value.as_str()?;
    (id.starts_with(prefix)
        && id.len() <= 160
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then(|| id.to_owned())
}
