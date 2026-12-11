use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub(crate) struct Bridge {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
    line: String,
}

#[derive(Deserialize)]
struct Reply<T> {
    value: Option<T>,
    error: Option<String>,
}

impl Bridge {
    pub fn start() -> Result<Self> {
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let jar = std::env::var_os("CORPUS_BRIDGE")
            .map(PathBuf::from)
            .unwrap_or_else(|| project.join("target/tibetan-document-search-0.1.0.jar"));
        let java = std::env::var_os("CORPUS_JAVA").unwrap_or_else(|| "java".into());
        anyhow::ensure!(
            jar.is_file(),
            "The BDRC helper is missing at {}",
            jar.display()
        );
        let mut child = Command::new(java)
            .args(["-Djava.awt.headless=true", "-cp"])
            .arg(&jar)
            .arg("search.RustBridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("Start the local BDRC helper")?;
        let input = BufWriter::new(child.stdin.take().context("BDRC input stream")?);
        let output = BufReader::new(child.stdout.take().context("BDRC output stream")?);
        Ok(Self {
            child,
            input,
            output,
            line: String::new(),
        })
    }

    pub fn request<T: DeserializeOwned>(&mut self, message: Value) -> Result<T> {
        serde_json::to_writer(&mut self.input, &message)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        self.line.clear();
        if self.output.read_line(&mut self.line)? == 0 {
            bail!("The local BDRC helper stopped unexpectedly");
        }
        let reply: Reply<T> =
            serde_json::from_str(&self.line).context("Read the BDRC helper response")?;
        match reply.value {
            Some(value) => Ok(value),
            None => bail!(
                "{}",
                reply
                    .error
                    .as_deref()
                    .unwrap_or("Empty BDRC helper response")
            ),
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
