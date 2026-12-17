//! Build one bounded, immutable snapshot per sync, never reopening the ledger
//! on a continuation. The next sync also releases abandoned pages.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::sync::Mutex;

use lithe_plugin_sdk::{FunctionError, PluginError};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{check_source, invalid, ledger};

const MAX_BYTES: usize = 16 << 20;
const MAX_FILES: usize = 4096;
const MAX_LINE: usize = 1 << 20;
// Keep every file within a single scan chunk and its expanded calls below
// the RPC result limit, even for long session IDs and densely packed rows.
const FILE_BYTES: usize = 96 << 10;
const FILE_CALLS: usize = 512;
const PAGE_BYTES: usize = (1 << 20) - 256;

type Known = BTreeMap<String, String>;

#[derive(Deserialize)]
struct Request {
    paths: Vec<PathBuf>,
    known: Option<Known>,
    cursor: Option<String>,
}

#[derive(Default)]
pub struct Pages(Mutex<Pending>);

#[derive(Default)]
struct Pending {
    paths: Vec<PathBuf>,
    sequence: u64,
    pages: VecDeque<Vec<Value>>,
}

fn limit() -> FunctionError {
    PluginError::new(
        "magpie.snapshotLimit",
        "Magpie history exceeds the snapshot limit.",
    )
    .into()
}

impl Pages {
    pub fn convert(
        &self,
        params: Value,
        check: impl Fn() -> Result<(), FunctionError>,
    ) -> Result<(Value, u64), FunctionError> {
        check_source(&params)?;
        let request: Request = serde_json::from_value(params).map_err(|_| invalid())?;
        let mut pending = self.0.lock().map_err(|_| invalid())?;
        check()?;
        let mut skipped = 0;
        match (request.known, request.cursor) {
            (Some(known), None) => {
                pending.pages.clear();
                let mut snapshot = Snapshot::default();
                for path in &request.paths {
                    if !path.is_absolute()
                        || path.file_name().is_none_or(|name| name != "usage.jsonl")
                        || !fs::symlink_metadata(path)?.is_file()
                    {
                        return Err(invalid());
                    }
                    let file = File::open(path)?;
                    let size = file.metadata()?.len();
                    let mut input = BufReader::new(file.take(size));
                    let mut line = Vec::new();
                    let mut consumed = 0;
                    while consumed < size {
                        check()?;
                        line.clear();
                        let n = input
                            .by_ref()
                            .take(MAX_LINE as u64 + 1)
                            .read_until(b'\n', &mut line)?;
                        if n == 0 || n > MAX_LINE {
                            return Err(invalid());
                        }
                        consumed += n as u64;
                        if line.iter().all(u8::is_ascii_whitespace) {
                            continue;
                        }
                        match ledger::project(&line) {
                            Ok(Some((id, row))) => snapshot.push(id, row)?,
                            Ok(None) => (),
                            Err(()) => skipped += 1,
                        }
                    }
                }
                // Never clear a prior commit on unreadable or unrecognized data.
                if skipped > 0 && snapshot.files.is_empty() {
                    return Err(invalid());
                }
                pending.pages = snapshot.pages(&known, check)?;
                pending.paths = request.paths;
            }
            (None, Some(cursor))
                if cursor == pending.sequence.to_string() && pending.paths == request.paths => {}
            _ => return Err(invalid()),
        }
        let files = pending.pages.pop_front().ok_or_else(invalid)?;
        let mut page = json!({});
        page["files"] = Value::Array(files);
        if !pending.pages.is_empty() {
            pending.sequence += 1;
            page["nextCursor"] = pending.sequence.to_string().into();
        } else {
            pending.paths.clear();
        }
        Ok((page, skipped))
    }
}

#[derive(Default)]
struct Snapshot {
    files: BTreeMap<String, Vec<Part>>,
    bytes: usize,
    count: usize,
}

struct Part {
    content: String,
    calls: usize,
}

impl Snapshot {
    fn push(&mut self, id: String, row: String) -> Result<(), FunctionError> {
        let parts = self.files.entry(id.clone()).or_default();
        if parts.last().is_none_or(|part| {
            part.calls == FILE_CALLS || part.content.len() + row.len() + 1 > FILE_BYTES
        }) {
            let content = format!("{}\n", serde_json::to_string(&id)?);
            self.bytes += content.len();
            self.count += 1;
            parts.push(Part { content, calls: 0 });
        }
        self.bytes += row.len() + 1;
        if self.bytes > MAX_BYTES || self.count > MAX_FILES {
            return Err(limit());
        }
        let part = parts.last_mut().ok_or_else(invalid)?;
        part.content.push_str(&row);
        part.content.push('\n');
        part.calls += 1;
        Ok(())
    }

    fn pages(
        self,
        known: &Known,
        check: impl Fn() -> Result<(), FunctionError>,
    ) -> Result<VecDeque<Vec<Value>>, FunctionError> {
        let mut pages = VecDeque::new();
        let mut current = Vec::new();
        let mut bytes = 0;
        for (id, parts) in self.files {
            let digest = Sha256::digest(id);
            for (index, part) in parts.into_iter().enumerate() {
                check()?;
                let name = format!("{digest:x}-{index:04}.jsonl");
                let mut entry = json!({"name":name});
                if known.get(&name).is_some_and(|expected| {
                    *expected == format!("{:x}", Sha256::digest(&part.content))
                }) {
                    entry["unchanged"] = true.into();
                } else {
                    entry["content"] = part.content.into();
                }
                let size = serde_json::to_vec(&entry)?.len() + 1;
                if bytes + size > PAGE_BYTES {
                    pages.push_back(std::mem::take(&mut current));
                    bytes = 0;
                }
                bytes += size;
                current.push(entry);
            }
        }
        pages.push_back(current);
        Ok(pages)
    }
}
